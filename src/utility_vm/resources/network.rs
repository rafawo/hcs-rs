// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The network adapters of a VM, for the endpoints in HCN namespaces.

use std::collections::HashMap;

use serde_json::{Value, json};
use winerror_rs::Result;

use super::{Key, Resources, Undo, guest_request};
use crate::computenetwork;
use crate::error::invalid;
use crate::json::to_value;
use crate::netschema::HostComputeEndpoint;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::ModifyResourceType;
use crate::schema::requests::system::ModifySettingRequest;
use crate::schema::utils::Guid;
use crate::utility_vm::Guest;

impl Resources {
    /// Adds an HCN namespace and an adapter for each endpoint in it, unless
    /// another container already did.
    pub(crate) async fn network(&mut self, namespace: &str) -> Result<()> {
        let id: Guid = namespace
            .parse()
            .map_err(|_| invalid(format!("{namespace:?} is not a namespace ID")))?;
        if !self.start_sharing(&Key::Namespace(id)) {
            return Ok(());
        }
        self.add_network(&id, &HashMap::new()).await
    }

    /// Adds a namespace as [`network`](Self::network) does, for the caller.
    /// `adapters` has the adapter IDs that they chose, by endpoint.
    pub(in crate::utility_vm) async fn attach_network(
        &mut self,
        namespace: &Guid,
        adapters: &HashMap<Guid, Guid>,
    ) -> Result<()> {
        self.start_attaching(&Key::Namespace(*namespace))?;
        self.add_network(namespace, adapters).await
    }

    async fn add_network(&mut self, id: &Guid, adapters: &HashMap<Guid, Guid>) -> Result<()> {
        let first = self.undo.len();
        let namespace = computenetwork::Namespace::open(id)?.document()?;
        if self.machine.guest == Guest::Windows {
            let settings = to_value(&namespace);
            let resource = ModifyResourceType::NetworkNamespace;
            self.add_in_guest(resource, settings.clone(), settings)
                .await?;
        }
        let endpoints = namespace.endpoint_ids();
        if let Some(unknown) = adapters.keys().find(|id| !endpoints.contains(id)) {
            return Err(invalid(format!("the namespace has no endpoint {unknown}")));
        }
        for endpoint in endpoints {
            let adapter = match adapters.get(&endpoint) {
                Some(chosen) => *chosen,
                None => Guid::new()?,
            };
            let endpoint = computenetwork::Endpoint::open(&endpoint)?.document()?;
            match self.machine.guest {
                Guest::Windows => self.windows_adapter(&adapter, &endpoint).await?,
                Guest::Linux => {
                    let settings = linux_adapter(id, &adapter, &endpoint);
                    let network = ModifyResourceType::Network;
                    self.adapter(
                        &adapter,
                        &endpoint,
                        guest_request(ModifyRequestType::Add, network.clone(), settings.clone()),
                        guest_request(ModifyRequestType::Remove, network, settings),
                    )
                    .await?;
                }
            }
        }
        self.finish_sharing(&Key::Namespace(*id), first, None);
        Ok(())
    }

    async fn windows_adapter(
        &mut self,
        adapter: &Guid,
        endpoint: &HostComputeEndpoint,
    ) -> Result<()> {
        let in_guest = |request_type, change: &str, settings| {
            let settings = json!({
                "AdapterId": adapter,
                "RequestType": change,
                "Settings": settings,
            });
            guest_request(request_type, ModifyResourceType::Network, settings)
        };
        // The guest learns the addresses before the adapter shows up.
        self.modify(&ModifySettingRequest {
            guest_request: in_guest(ModifyRequestType::Add, "PreAdd", to_value(endpoint)),
            ..ModifySettingRequest::default()
        })
        .await?;
        self.adapter(
            adapter,
            endpoint,
            in_guest(ModifyRequestType::Add, "Add", Value::Null),
            in_guest(ModifyRequestType::Remove, "Remove", Value::Null),
        )
        .await
    }

    /// Adds a network adapter to the VM, and has the guest use it.
    async fn adapter(
        &mut self,
        adapter: &Guid,
        endpoint: &HostComputeEndpoint,
        add_in_guest: Value,
        remove_in_guest: Value,
    ) -> Result<()> {
        let mut request = ModifySettingRequest {
            resource_path: format!("VirtualMachine/Devices/NetworkAdapters/{adapter}"),
            settings: json!({
                "EndpointId": endpoint.id,
                "MacAddress": endpoint.mac_address,
            }),
            guest_request: add_in_guest,
            ..ModifySettingRequest::default()
        };
        self.modify(&request).await?;
        request.request_type = ModifyRequestType::Remove;
        request.guest_request = remove_in_guest;
        self.undo.push(Undo::Request(request));
        Ok(())
    }
}

/// How the Linux agent wants to hear about an endpoint.
fn linux_adapter(namespace: &Guid, adapter: &Guid, endpoint: &HostComputeEndpoint) -> Value {
    let addresses = endpoint.ip_configurations.iter().map(
        |address| json!({ "IPAddress": address.ip_address, "PrefixLength": address.prefix_length }),
    );
    let routes = endpoint.routes.iter().map(|route| {
        json!({
            "NextHop": route.next_hop,
            "DestinationPrefix": route.destination_prefix,
            "Metric": route.metric,
        })
    });
    let dns = &endpoint.dns;
    let mut searches: Vec<&str> = dns.search.iter().map(String::as_str).collect();
    if !dns.domain.is_empty() {
        searches.insert(0, &dns.domain);
    }
    json!({
        "NamespaceID": namespace,
        "ID": adapter,
        "MacAddress": endpoint.mac_address,
        "DNSSuffix": searches.join(","),
        "DNSServerList": dns.server_list.join(","),
        "IPConfigs": addresses.collect::<Vec<_>>(),
        "Routes": routes.collect::<Vec<_>>(),
    })
}
