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

use super::{Key, Resources, guest_request, on_host};
use crate::Guid;
use crate::computenetwork;
use crate::error::invalid;
use crate::json::to_value;
use crate::netschema::HostComputeEndpoint;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{
    ModifyResourceType, NetworkModifyRequestType as Step, NetworkModifySettingRequest,
};
use crate::schema::requests::system::ModifySettingRequest;
use crate::schema::virtual_machines::resources::network::NetworkAdapter;
use crate::utility_vm::Guest;

impl Resources {
    /// Adds an HCN namespace and an adapter for each endpoint in it, unless
    /// another container already did. Returns the namespace's ID in the guest.
    pub(crate) async fn network(&mut self, namespace: &str) -> Result<String> {
        let id: Guid = namespace
            .parse()
            .map_err(|_| invalid(format!("{namespace:?} is not a namespace ID")))?;
        let key = Key::Namespace(id);
        if self.start_sharing(&key).await {
            self.add_network(&id, None, &HashMap::new()).await?;
        }
        match self.machine.guest {
            Guest::Windows => self.shared_path(&key),
            Guest::Linux => self.machine.sharing.take_path(&key).ok_or_else(|| {
                invalid(format!(
                    "another container got the adapters for {key}, which only one in a Linux VM can"
                ))
            }),
        }
    }

    /// Adds a namespace as [`network`](Self::network) does, for the caller, who
    /// can choose its ID in the guest. `adapters` has the adapter IDs that they
    /// chose, by endpoint.
    pub(in crate::utility_vm) async fn attach_network(
        &mut self,
        namespace: &Guid,
        id_in_guest: Option<Guid>,
        adapters: &HashMap<Guid, Guid>,
    ) -> Result<()> {
        self.start_attaching(&Key::Namespace(*namespace)).await?;
        self.add_network(namespace, id_in_guest, adapters).await
    }

    async fn add_network(
        &mut self,
        id: &Guid,
        id_in_guest: Option<Guid>,
        adapters: &HashMap<Guid, Guid>,
    ) -> Result<()> {
        let first = self.undo.len();
        let id_in_guest = match (self.machine.guest, id_in_guest) {
            // The agent gives an ID to one container for good, and the next one
            // may need the same namespace.
            (Guest::Linux, id) => id.map_or_else(Guid::new, Ok)?,
            (Guest::Windows, None) => *id,
            (Guest::Windows, Some(_)) => {
                return Err(invalid("a namespace has the same ID in a Windows VM"));
            }
        };
        let namespace = computenetwork::Namespace::open(*id)?.document()?;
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
            let endpoint = computenetwork::Endpoint::open(endpoint)?.document()?;
            match self.machine.guest {
                Guest::Windows => self.windows_adapter(&adapter, &endpoint).await?,
                Guest::Linux => {
                    let settings = linux_adapter(&id_in_guest, &adapter, &endpoint);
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
        let id_in_guest = Some(id_in_guest.to_string());
        self.finish_sharing(&Key::Namespace(*id), first, id_in_guest);
        Ok(())
    }

    async fn windows_adapter(
        &mut self,
        adapter: &Guid,
        endpoint: &HostComputeEndpoint,
    ) -> Result<()> {
        let in_guest = |request_type, step, settings| {
            let settings = to_value(&NetworkModifySettingRequest {
                request_type: step,
                adapter_id: adapter.to_string(),
                settings,
            });
            guest_request(request_type, ModifyResourceType::Network, settings)
        };
        // The guest learns the addresses before the adapter shows up.
        self.modify(&ModifySettingRequest {
            guest_request: in_guest(ModifyRequestType::Add, Step::PreAdd, to_value(endpoint)),
            ..ModifySettingRequest::default()
        })
        .await?;
        self.adapter(
            adapter,
            endpoint,
            in_guest(ModifyRequestType::Add, Step::Add, Value::Null),
            in_guest(ModifyRequestType::Remove, Step::Remove, Value::Null),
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
        let resource = format!("VirtualMachine/Devices/NetworkAdapters/{adapter}");
        let settings = to_value(&NetworkAdapter {
            endpoint_id: endpoint.id,
            mac_address: Some(endpoint.mac_address.clone()),
            ..NetworkAdapter::default()
        });
        let mut add = on_host(ModifyRequestType::Add, &resource, settings.clone());
        add.guest_request = add_in_guest;
        let mut remove = on_host(ModifyRequestType::Remove, &resource, settings);
        remove.guest_request = remove_in_guest;
        self.change(&add, [remove]).await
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
