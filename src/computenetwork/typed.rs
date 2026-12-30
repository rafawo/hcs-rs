// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! HCN calls with the documents of [`crate::netschema`].

use serde::Serialize;
use serde::de::DeserializeOwned;
use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use winerror_rs::{Error, HResult, Result, codes};
use winutils_rs::guid::Guid;

use super::{Endpoint, LoadBalancer, Namespace, Network};
use crate::netschema::{
    EndpointPolicy, HostComputeEndpoint, HostComputeLoadBalancer, HostComputeNamespace,
    HostComputeNetwork, HostComputeQuery, ModifyRequest, NetworkPolicy, RequestType,
};

fn to_json(document: &impl Serialize) -> String {
    serde_json::to_string(document).expect("HCN documents serialize")
}

fn from_json<T: DeserializeOwned>(document: &str) -> Result<T> {
    serde_json::from_str(document).map_err(|error| {
        Error::with_detail(
            codes::E_UNEXPECTED,
            format!("HCN returned a document this crate can't read: {error}: {document}"),
        )
    })
}

/// HCN has codes of its own only for some kinds of object.
fn is_not_found(error: &Error) -> bool {
    [
        codes::HCN_E_NETWORK_NOT_FOUND,
        codes::HCN_E_ENDPOINT_NOT_FOUND,
        HResult::from_win32(ERROR_NOT_FOUND),
    ]
    .contains(&error.code())
}

fn or_new(id: Option<Guid>) -> Result<Guid> {
    id.map_or_else(Guid::new, Ok)
}

fn request(resource_type: &str, request_type: RequestType, settings: serde_json::Value) -> String {
    to_json(&ModifyRequest {
        resource_type: resource_type.to_owned(),
        request_type,
        settings,
    })
}

/// Defines `list` and `document` for an HCN object.
macro_rules! typed {
    ($name:ident, $document:ident, $what:literal) => {
        impl $name {
            #[doc = concat!("The ", $what, "s that match `query`.")]
            pub fn list(query: &HostComputeQuery) -> Result<Vec<$document>> {
                let query = to_json(query);
                let ids: Vec<Guid> = from_json(&Self::enumerate(Some(&query))?)?;
                let mut found = Vec::with_capacity(ids.len());
                for id in ids {
                    match Self::open(&id).and_then(|object| object.document()) {
                        Ok(document) => found.push(document),
                        // It was deleted since it was listed.
                        Err(error) if is_not_found(&error) => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok(found)
            }

            #[doc = concat!("The ", $what, "'s properties.")]
            pub fn document(&self) -> Result<$document> {
                from_json(&self.properties(None)?)
            }

            #[doc = concat!("The ", $what, "'s ID.")]
            pub fn id(&self) -> Result<Guid> {
                self.document()?
                    .id
                    .ok_or_else(|| Error::with_detail(codes::E_UNEXPECTED, "HCN returned no ID"))
            }
        }
    };
}

typed!(Network, HostComputeNetwork, "network");
typed!(Endpoint, HostComputeEndpoint, "endpoint");
typed!(Namespace, HostComputeNamespace, "namespace");
typed!(LoadBalancer, HostComputeLoadBalancer, "load balancer");

impl Network {
    /// Creates a network. It gets a new ID if the document has none.
    pub fn create_from(network: &HostComputeNetwork) -> Result<Self> {
        Self::create(&or_new(network.id)?, &to_json(network))
    }

    /// The first network named `name`, if any.
    pub fn find(name: &str) -> Result<Option<HostComputeNetwork>> {
        Ok(Self::list(&HostComputeQuery::by_name(name))?
            .into_iter()
            .next())
    }

    /// Creates an endpoint on this network. It gets a new ID if the document
    /// has none.
    pub fn add_endpoint(&self, endpoint: &HostComputeEndpoint) -> Result<Endpoint> {
        let mut endpoint = endpoint.clone();
        endpoint.host_compute_network = Some(self.id()?);
        self.create_endpoint(&or_new(endpoint.id)?, &to_json(&endpoint))
    }

    /// Adds, updates or removes policies.
    pub fn change_policies(&self, change: RequestType, policies: &[NetworkPolicy]) -> Result<()> {
        let settings = serde_json::json!({ "Policies": policies });
        self.modify(&request("Policy", change, settings))
    }
}

impl Endpoint {
    /// The first endpoint named `name`, if any.
    pub fn find(name: &str) -> Result<Option<HostComputeEndpoint>> {
        Ok(Self::list(&HostComputeQuery::by_name(name))?
            .into_iter()
            .next())
    }

    /// Adds, updates or removes policies.
    pub fn change_policies(&self, change: RequestType, policies: &[EndpointPolicy]) -> Result<()> {
        let settings = serde_json::json!({ "Policies": policies });
        self.modify(&request("Policy", change, settings))
    }
}

impl Namespace {
    /// Creates a namespace. It gets a new ID if the document has none.
    pub fn create_from(namespace: &HostComputeNamespace) -> Result<Self> {
        Self::create(&or_new(namespace.id)?, &to_json(namespace))
    }

    /// Puts an endpoint in the namespace, for the containers in it to use.
    pub fn add_endpoint(&self, endpoint: &Guid) -> Result<()> {
        self.change_endpoint(RequestType::Add, endpoint)
    }

    /// Takes an endpoint out of the namespace.
    pub fn remove_endpoint(&self, endpoint: &Guid) -> Result<()> {
        self.change_endpoint(RequestType::Remove, endpoint)
    }

    fn change_endpoint(&self, change: RequestType, endpoint: &Guid) -> Result<()> {
        let settings = serde_json::json!({ "EndpointId": endpoint });
        self.modify(&request("Endpoint", change, settings))
    }
}

impl LoadBalancer {
    /// Creates a load balancer. It gets a new ID if the document has none.
    pub fn create_from(load_balancer: &HostComputeLoadBalancer) -> Result<Self> {
        Self::create(&or_new(load_balancer.id)?, &to_json(load_balancer))
    }
}
