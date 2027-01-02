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

use super::resources::make_savable;
use super::{Access, UtilityVm, UtilityVmBuilder};
use crate::computecore::{Held, block_on, create_empty_runtime_state_file, run_blocking};
use crate::container::system;
use crate::json::{host_path, to_json};
use crate::schema::options::{PauseNotification, PauseOptions, PauseReason, SaveOptions, SaveType};
use crate::schema::responses::system::State;
use crate::schema::virtual_machines::RestoreState;
use crate::storage::create_folder_of;

fn pause_options(reason: PauseReason) -> String {
    to_json(&PauseOptions {
        hosted_notification: PauseNotification { reason },
        ..PauseOptions::default()
    })
}

/// Saved VMs and clones, which go on where another VM was paused, with the same
/// programs, instead of booting.
///
/// Describe such a VM as the other one was at that moment. Only its ID and the
/// paths on the host can differ:
///
/// - Add the disks and shares that were attached later with
///   [`configure`](Self::configure), at the same controllers and LUNs and with
///   the same names. It doesn't start without them. Call
///   [`savable`](Self::savable) after that, which gives the shares the options
///   that they had.
/// - Give it its own copies of the disks that the guest can write to, made after
///   the other VM was paused.
/// - Detach networks before a VM is saved, and attach others to the new one when
///   it runs.
///
/// Inside, all VMs that come from one are the same at first:
///
/// - **Random numbers:** Their kernels and programs can make the same keys,
///   UUIDs and session IDs. So give each kernel random data from the host first,
///   and only then start programs that make keys. Linux takes the data with the
///   ioctls `RNDADDENTROPY` and `RNDRESEEDCRNG` of `/dev/random`.
/// - **Names:** Linux guests have the same host name and `/etc/machine-id`.
impl UtilityVmBuilder {
    /// Leaves out what a VM can't be [saved](UtilityVm::save) with.
    ///
    /// A Linux VM has no device for the host's folders then, so sharing one
    /// fails. The shares of a Windows VM, also those that are attached later,
    /// have no locks on files and no notifications about changes, and the
    /// host's files aren't mapped into its memory.
    /// [`smb_options`](super::ShareBuilder::smb_options) chooses otherwise.
    pub fn savable(mut self) -> Self {
        self.machine.devices.plan9 = None;
        for share in self.own_shares() {
            make_savable(&mut share.options);
        }
        self
    }

    /// Starts the VM from the state that [`UtilityVm::save`] wrote to `state`,
    /// instead of booting it. Several VMs can start from one file, and none
    /// needs it once it runs.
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
    /// even if it is dropped. Only [`close`](UtilityVm::close) stops it at once.
    /// Its clones go on then.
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
/// [`savable`](UtilityVmBuilder::savable). Saving one with containers in it is
/// **not tested**.
///
/// # What the programs in it lose
///
/// A pause takes little from them, as [`pause`](Self::pause) says. But in a VM
/// that starts again from a file, as a clone, or on another host after a
/// [migration](Self::send), they have lost their host: nobody reads what they
/// print, writes to them or hears of their exit. They go on, with two
/// exceptions:
///
/// - **Output:** A process that prints more to a pipe ends, or stops until it is
///   killed. In a Linux VM, so does the first process of a container, and a
///   process of the VM itself, if its output is
///   [`Null`](crate::container::Stdio::Null). To let one go on, redirect the
///   output in its command, such as `sh -c "server > /dev/null 2>&1"`.
/// - **The end of a process in a Linux VM:** Microsoft's agent for Linux connects
///   to the host again, which takes 0.1 seconds or more. If a process ends before
///   that, the agent crashes, and the VM with it. This happens if one prints to a
///   pipe all the time. Then [`start`](Self::start) fails with
///   `HCS_E_UNEXPECTED_EXIT`. In about one of 100 such cases, it never returns, as
///   Windows waits for the agent without a limit. Only the end of the VM ends the
///   wait, so give [`start_async`](Self::start_async) a limit of your own, and
///   [`close`](Self::close) the VM after that.
///
/// HCS connects to the agent of a restored or cloned VM again. A program that
/// talks to the agent itself does that with
/// [`GuestListener::accept_again`](crate::guest::GuestListener::accept_again).
impl UtilityVm {
    /// Stops the VM's processors. Its memory stays as it is.
    ///
    /// Until it continues, the guest's agent can't answer. So attaching,
    /// detaching and new commands fail with `HCS_E_INVALID_STATE`, and nobody
    /// reaches the processes, as [`Child`](crate::container::Child) describes.
    /// What is dropped meanwhile can stay in the VM until it stops.
    ///
    /// A Linux guest loses nothing of what its programs read and write. What is
    /// written to a program in a Windows guest meanwhile is lost, and on Windows
    /// Server 2022, so can be a part of what it writes at that moment. If a
    /// program in a Windows guest ends at that moment, HCS may never report it.
    /// [`Child::kill`](crate::container::Child::kill) finds out after the
    /// resume, and ends the waiting.
    ///
    /// While a Linux VM with a container in it is paused, HCS can't list the
    /// compute systems of this computer either. So
    /// [`enumerate`](crate::computecore::ComputeSystem::enumerate) waits, in
    /// every program.
    ///
    /// Commands through HCS work again after [`resume`](Self::resume). A
    /// [`GuestConnection`](crate::guest::GuestConnection) stays open, and so do
    /// the streams of its processes. Other Hyper-V sockets to the VM close.
    ///
    /// Hyper-V corrects the guest's clock then. That of a Linux guest without
    /// `chronyd` can stay a part of a second behind.
    ///
    /// Fails with `HCS_E_INVALID_STATE` while a [migration](Self::send) of the VM
    /// isn't over, because Windows gets stuck then.
    pub fn pause(&self) -> Result<()> {
        block_on(self.pause_async())
    }

    /// Pauses the VM as [`pause`](Self::pause) does.
    pub async fn pause_async(&self) -> Result<()> {
        self.require_no_migration()?;
        self.system().pause_async(None).await
    }

    /// Continues after [`pause`](Self::pause), or after saving failed. Fails while
    /// a migration isn't over, as `pause` does.
    pub fn resume(&self) -> Result<()> {
        block_on(self.resume_async())
    }

    /// Continues as [`resume`](Self::resume) does.
    pub async fn resume_async(&self) -> Result<()> {
        self.require_no_migration()?;
        self.system().resume_async(None).await
    }

    /// Pauses the VM, if it isn't yet, and writes its memory and the state of
    /// its devices to the file `state`. [`close`](Self::close) it afterwards. A
    /// VM with [`restored_from`](UtilityVmBuilder::restored_from) continues from
    /// there.
    ///
    /// It also works if a live migration [failed at the end](Self#when-it-fails),
    /// when nothing else can bring the VM back.
    ///
    /// If this fails, the VM may be paused: [`resume`](Self::resume) it, or try
    /// again. There is no file then, **not even one that was there before**. To keep
    /// an older state until the new one is complete, save to another name, and
    /// rename the file.
    ///
    /// Whoever can read the file has all that was in the VM's memory, such as
    /// passwords and keys. If its folder isn't there, it is created for
    /// [administrators only](crate::storage#who-has-access).
    pub fn save(&self, state: &Path) -> Result<()> {
        block_on(self.save_async(state))
    }

    /// Saves the VM as [`save`](Self::save) does. If the future is dropped, the
    /// VM may be paused too, and the file may stay, and be incomplete.
    pub async fn save_async(&self, state: &Path) -> Result<()> {
        // Before it replaces a file.
        self.allow_save().await?;
        let options = SaveOptions {
            save_type: Some(SaveType::ToFile),
            save_state_file_path: host_path(state),
        };
        let (vm, path) = (self.id().to_owned(), state.to_owned());
        let create = move || {
            create_folder_of(&path)?;
            create_empty_runtime_state_file(&path)?;
            // The VM's own account writes it.
            let access = Access::grant(&vm, &path);
            access.inspect_err(|_| {
                let _ = std::fs::remove_file(&path);
            })
        };
        let access = Held::new(run_blocking(create).await?);
        let saved = self.save_with(PauseReason::Save, options).await;
        let (access, path, failed) = (access.take(), state.to_owned(), saved.is_err());
        let finish = move || {
            drop(access);
            match failed {
                true => std::fs::remove_file(path),
                false => Ok(()),
            }
        };
        let _ = run_blocking(finish).await;
        saved
    }

    /// Pauses the VM for good, and makes it one that others can be
    /// [cloned from](UtilityVmBuilder::cloned_from). Its memory can't be
    /// [reserved](UtilityVmBuilder::reserve_memory).
    ///
    /// If this fails, the VM may be paused all the same:
    /// [`resume`](Self::resume) it, or try again.
    pub fn save_as_template(&self) -> Result<()> {
        block_on(self.save_as_template_async())
    }

    /// Makes the VM a template as [`save_as_template`](Self::save_as_template)
    /// does.
    pub async fn save_as_template_async(&self) -> Result<()> {
        self.allow_save().await?;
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
        let state = system::properties(self.system(), None).await?.state;
        // HCS refuses to pause a VM twice.
        if state != Some(State::Paused) {
            let options = pause_options(reason);
            self.system().pause_async(Some(&options)).await?;
        }
        self.system().save_async(Some(&to_json(&options))).await
    }
}
