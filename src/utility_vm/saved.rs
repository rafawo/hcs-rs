// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Pausing VMs, saving them, and starting new ones from what was saved.

use std::path::Path;
use std::sync::Arc;

use winerror_rs::Result;

use super::{UtilityVm, UtilityVmBuilder};
use crate::computecore::{block_on, create_empty_runtime_state_file, grant_vm_access};
use crate::json::{host_path, to_json};
use crate::schema::options::{PauseNotification, PauseOptions, PauseReason, SaveOptions, SaveType};
use crate::schema::virtual_machines::RestoreState;

fn pause_options(reason: PauseReason) -> String {
    to_json(&PauseOptions {
        hosted_notification: PauseNotification { reason },
        ..PauseOptions::default()
    })
}

impl UtilityVmBuilder {
    /// Leaves out what a VM can't be [saved](UtilityVm::save) with: the
    /// device that shares the host's folders with Linux containers. A Windows
    /// VM's own files are shared without the shortcuts that would tie it to
    /// this host's memory.
    pub fn savable(mut self) -> Self {
        self.machine.devices.plan9 = None;
        if let Some(smb) = &mut self.machine.devices.virtual_smb {
            for share in &mut smb.shares {
                share.options.no_locks = true;
                share.options.pseudo_dirnotify = true;
                share.options.no_directmap = true;
            }
        }
        self
    }

    /// Starts the VM from the state that [`UtilityVm::save`] wrote to `state`,
    /// instead of booting it. Describe the VM as the saved one was; only its
    /// ID and the paths can differ. Its disks must be as they were when it was
    /// saved, so give each VM that starts from the same state copies of them.
    pub fn restored_from(mut self, state: &Path) -> Self {
        self.machine.restore_state = Some(RestoreState {
            save_state_file_path: host_path(state),
            ..RestoreState::default()
        });
        self.files.push(state.to_owned());
        self
    }

    /// Starts the VM as a clone of `template`, after
    /// [`UtilityVm::save_as_template`]. Clones share the template's memory
    /// until they change it. The template stays until its clones are gone,
    /// even if it is dropped.
    ///
    /// Describe the VM as the template was, as for
    /// [`restored_from`](Self::restored_from).
    pub fn cloned_from(mut self, template: &UtilityVm) -> Self {
        self.machine.restore_state = Some(RestoreState {
            template_system_id: template.id().to_owned(),
            ..RestoreState::default()
        });
        self.template = Some(Arc::clone(&template.machine));
        self
    }
}

/// Pausing and saving. A VM that will be saved must be
/// [`savable`](UtilityVmBuilder::savable).
///
/// A program that talks to the agent itself gets a connection to that of a
/// restored or cloned VM with
/// [`GuestListener::accept_again`](crate::guest::GuestListener::accept_again).
impl UtilityVm {
    /// Stops the VM's processors. Its memory stays as it is.
    ///
    /// Commands through HCS work again after [`resume`](Self::resume). A
    /// [`GuestConnection`](crate::guest::GuestConnection) stays open, and so do
    /// the streams of its processes. Other Hyper-V sockets to the VM close.
    pub fn pause(&self) -> Result<()> {
        block_on(self.pause_async())
    }

    /// Pauses the VM as [`pause`](Self::pause) does.
    pub async fn pause_async(&self) -> Result<()> {
        self.system().pause_async(None).await
    }

    /// Continues after [`pause`](Self::pause).
    pub fn resume(&self) -> Result<()> {
        block_on(self.resume_async())
    }

    /// Continues as [`resume`](Self::resume) does.
    pub async fn resume_async(&self) -> Result<()> {
        self.system().resume_async(None).await
    }

    /// Pauses the VM, and writes its memory and the state of its devices to
    /// the new file `state`. [`close`](Self::close) it afterwards. A VM with
    /// [`restored_from`](UtilityVmBuilder::restored_from) continues from
    /// there.
    pub fn save(&self, state: &Path) -> Result<()> {
        block_on(self.save_async(state))
    }

    /// Saves the VM as [`save`](Self::save) does.
    pub async fn save_async(&self, state: &Path) -> Result<()> {
        // The VM's own account writes it.
        create_empty_runtime_state_file(state)?;
        grant_vm_access(self.id(), state)?;
        self.save_with(
            PauseReason::Save,
            SaveOptions {
                save_type: Some(SaveType::ToFile),
                save_state_file_path: host_path(state),
            },
        )
        .await
    }

    /// Pauses the VM for good, and makes it one that others can be
    /// [cloned from](UtilityVmBuilder::cloned_from).
    pub fn save_as_template(&self) -> Result<()> {
        block_on(self.save_as_template_async())
    }

    /// Makes the VM a template as [`save_as_template`](Self::save_as_template)
    /// does.
    pub async fn save_as_template_async(&self) -> Result<()> {
        self.save_with(
            PauseReason::Template,
            SaveOptions {
                save_type: Some(SaveType::AsTemplate),
                ..SaveOptions::default()
            },
        )
        .await
    }

    async fn save_with(&self, reason: PauseReason, options: SaveOptions) -> Result<()> {
        let system = self.system();
        system.pause_async(Some(&pause_options(reason))).await?;
        system.save_async(Some(&to_json(&options))).await
    }
}
