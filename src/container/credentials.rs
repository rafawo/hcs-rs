// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`CredentialGuard`].

use winerror_rs::Result;

use super::service;
use crate::error::unexpected;
use crate::schema::containers::credential_guard::{
    CcgAddInstanceRequest, CcgInstance, CcgModifyOperation, CcgModifyOperationType,
    CcgOperationRequest, CcgRemoveInstanceRequest, CcgSystemInfo, CcgTransport,
};
use crate::schema::requests::service::PropertyType;

/// Lets a container act as a group managed service account: a service on the
/// host, the container credential guard, gets the account's credentials for
/// it. Dropping this ends that.
#[derive(Debug)]
pub(super) struct CredentialGuard {
    /// `None` once removed.
    id: Option<String>,
}

fn modify(operation: CcgModifyOperationType, details: CcgModifyOperation) -> Result<()> {
    let request = CcgOperationRequest {
        operation,
        operation_details: details,
    };
    service::modify(PropertyType::ContainerCredentialGuard, &request)
}

impl CredentialGuard {
    /// Adds a guard for the container `id`. Also returns what the container's
    /// document says about it.
    pub(super) fn add(
        id: &str,
        credential_spec: &str,
        transport: CcgTransport,
    ) -> Result<(Self, CcgInstance)> {
        let request = CcgAddInstanceRequest {
            id: id.to_owned(),
            credential_spec: credential_spec.to_owned(),
            transport,
        };
        modify(
            CcgModifyOperationType::AddInstance,
            CcgModifyOperation::AddInstance(request),
        )?;
        let guard = Self {
            id: Some(id.to_owned()),
        };
        let guards: CcgSystemInfo = service::property(PropertyType::ContainerCredentialGuard)?;
        let mut instances = guards.instances.into_iter();
        let instance = instances
            .find(|instance| instance.id == id)
            .ok_or_else(|| unexpected(format!("Windows lost the credentials of {id}")))?;
        Ok((guard, instance))
    }

    fn remove(&mut self) -> Result<()> {
        let Some(id) = self.id.take() else {
            return Ok(());
        };
        modify(
            CcgModifyOperationType::RemoveInstance,
            CcgModifyOperation::RemoveInstance(CcgRemoveInstanceRequest { id }),
        )
    }

    pub(super) fn close(mut self) -> Result<()> {
        self.remove()
    }
}

impl Drop for CredentialGuard {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}
