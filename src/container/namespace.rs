// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`OwnNamespace`].

use winerror_rs::Result;

use crate::Guid;
use crate::computecore::run_blocking;
use crate::computenetwork::Namespace;
use crate::netschema::HostComputeNamespace;

/// Takes the container `id`, which ended with the service of HCS, out of its
/// namespace. HNS would count it there for good.
pub(super) async fn take_out(id: String, namespace: Guid) {
    let take_out = move || Namespace::open(namespace)?.remove_container(&id);
    // If this fails, nobody can delete the namespace, which then says why.
    let _ = run_blocking(take_out).await;
}

/// An HCN namespace without an endpoint, for a container without a network.
/// Dropping this deletes it.
///
/// Without a namespace, HCS makes a network compartment for the container and
/// never removes it. Once there are 4,095 of them, Windows can't create
/// containers any more, until it restarts.
#[derive(Debug)]
pub(super) struct OwnNamespace {
    /// `None` once deleted.
    id: Option<Guid>,
}

impl OwnNamespace {
    /// Creates a namespace, and also returns its ID.
    pub(super) async fn create() -> Result<(Self, Guid)> {
        let id = Guid::new()?;
        let create = move || {
            let document = HostComputeNamespace {
                id: Some(id),
                ..HostComputeNamespace::default()
            };
            Namespace::create_from(&document)?;
            Ok((Self { id: Some(id) }, id))
        };
        // This takes a while if the Host Network Service has to start first.
        run_blocking(create).await
    }

    fn delete(&mut self) -> Result<()> {
        self.id.take().map_or(Ok(()), Namespace::delete)
    }

    /// Deletes the namespace, whose container has to be closed already.
    pub(super) async fn close(mut self) -> Result<()> {
        run_blocking(move || self.delete()).await
    }
}

impl Drop for OwnNamespace {
    fn drop(&mut self) {
        let _ = self.delete();
    }
}
