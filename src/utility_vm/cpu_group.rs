// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`CpuGroup`].

use serde::Serialize;
use winerror_rs::{Error, Result, codes};

use crate::computecore::{modify_service_settings, service_properties};
use crate::schema::processors::{
    CpuGroupConfig, CpuGroupConfigurations, CreateGroupOperation, DeleteGroupOperation,
    HostProcessorModificationRequest, ModifyServiceOperation, SetPropertyOperation,
};
use crate::schema::requests::service::{ModificationRequest, PropertyQuery, PropertyType};
use crate::schema::responses::service::ServiceProperties;
use crate::schema::utils::Guid;

/// The codes hcsshim defines for `SetProperty`.
const CAPACITY: u32 = 0x0001_0000;
const SCHEDULING_PRIORITY: u32 = 0x0002_0000;
const IDLE_PROCESSOR_RESERVE: u32 = 0x0003_0000;

/// A set of the host's processors that VMs are limited to, together. Put a
/// VM in one with
/// [`UtilityVmBuilder::cpu_group`](super::UtilityVmBuilder::cpu_group).
///
/// The host's hypervisor must use its classic or core scheduler: Windows
/// Server does, unless it was changed, and Windows 10 and 11 don't. A group
/// stays until it is [deleted](Self::delete) or the host restarts.
///
/// **Not tested:** the machines that run this crate's tests have a scheduler
/// without CPU groups. This follows
/// [Microsoft's documentation](https://learn.microsoft.com/windows-server/virtualization/hyper-v/manage/manage-hyper-v-cpugroups)
/// and what [hcsshim](https://github.com/microsoft/hcsshim) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CpuGroup {
    id: Guid,
}

fn modify(operation: ModifyServiceOperation, details: &impl Serialize) -> Result<()> {
    let request = HostProcessorModificationRequest {
        operation: Some(operation),
        operation_details: Some(serde_json::to_value(details).expect("operations serialize")),
    };
    let request = ModificationRequest {
        property_type: PropertyType::CpuGroup,
        settings: serde_json::to_value(&request).expect("requests serialize"),
    };
    let request = serde_json::to_string(&request).expect("requests serialize");
    modify_service_settings(&request).map(drop)
}

impl CpuGroup {
    /// Creates a group of the logical processors with these indexes. A
    /// processor can be in one group only.
    pub fn create(processors: &[u32]) -> Result<Self> {
        Self::create_with_id(Guid::new()?, processors)
    }

    /// Creates a group as [`create`](Self::create) does, with an ID that the
    /// caller chose.
    pub fn create_with_id(id: Guid, processors: &[u32]) -> Result<Self> {
        let details = CreateGroupOperation {
            group_id: Some(id),
            logical_processor_count: Some(processors.len() as u32),
            logical_processors: processors.to_vec(),
        };
        modify(ModifyServiceOperation::CreateGroup, &details)?;
        Ok(Self { id })
    }

    /// A group that already exists.
    pub fn open(id: Guid) -> Self {
        Self { id }
    }

    /// The group's ID.
    pub fn id(&self) -> Guid {
        self.id
    }

    /// The host's groups.
    pub fn list() -> Result<Vec<CpuGroupConfig>> {
        let query = PropertyQuery {
            property_types: vec![PropertyType::CpuGroup],
            ..PropertyQuery::default()
        };
        let query = serde_json::to_string(&query).expect("PropertyQuery serializes");
        let document = service_properties(Some(&query))?;
        let parse = |document: &str| -> serde_json::Result<Vec<CpuGroupConfig>> {
            let properties: ServiceProperties = serde_json::from_str(document)?;
            let groups = properties.properties.into_iter().next();
            let groups: CpuGroupConfigurations =
                serde_json::from_value(groups.unwrap_or_else(|| serde_json::json!({})))?;
            Ok(groups.cpu_groups)
        };
        parse(&document)
            .map_err(|error| Error::with_detail(codes::E_FAIL, format!("{error} in {document}")))
    }

    fn set_property(&self, code: u32, value: u32) -> Result<()> {
        let details = SetPropertyOperation {
            group_id: Some(self.id),
            property_code: Some(code),
            property_value: Some(value.into()),
        };
        modify(ModifyServiceOperation::SetProperty, &details)
    }

    /// Limits the group's VMs, together, to a share of the time of its
    /// processors: 65,536 is all of it, and 32,768 half.
    pub fn set_capacity(&self, capacity: u32) -> Result<()> {
        self.set_property(CAPACITY, capacity)
    }

    /// Sets the group's scheduling priority. The value goes to the
    /// hypervisor as it is: its meaning isn't documented, and hcsshim
    /// defines the property but doesn't use it.
    pub fn set_scheduling_priority(&self, priority: u32) -> Result<()> {
        self.set_property(SCHEDULING_PRIORITY, priority)
    }

    /// Sets the group's reserve of idle logical processors. As with
    /// [`set_scheduling_priority`](Self::set_scheduling_priority), the
    /// value's meaning isn't documented.
    pub fn set_idle_processor_reserve(&self, reserve: u32) -> Result<()> {
        self.set_property(IDLE_PROCESSOR_RESERVE, reserve)
    }

    /// Deletes the group. It fails while a VM is in it, even a stopped one.
    pub fn delete(self) -> Result<()> {
        let details = DeleteGroupOperation {
            group_id: Some(self.id),
        };
        modify(ModifyServiceOperation::DeleteGroup, &details)
    }
}
