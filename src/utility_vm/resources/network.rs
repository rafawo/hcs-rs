// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The network adapters of a VM, for the endpoints in HCN namespaces.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use winerror_rs::Result;

use super::{Key, Resources, Undo, in_guest};
use crate::Guid;
use crate::computecore::run_blocking;
use crate::computenetwork::{Endpoint, Namespace};
use crate::error::invalid;
use crate::json::to_value;
use crate::netschema::{EndpointPolicy, HostComputeEndpoint, HostComputeNamespace};
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{
    ModifyResourceType, NetworkModifyRequestType as Step, NetworkModifySettingRequest,
};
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
        if self.start_sharing(&key).await? {
            self.add_network(&id, None, &[]).await?;
        }
        if self.machine.guest == Guest::Windows {
            return self.shared_path(&key);
        }
        let id = self.machine.sharing.take_path(&key).ok_or_else(|| {
            invalid(format!(
                "another container got the adapters for {key}, which only one in a Linux VM can"
            ))
        })?;
        // Unless the container is created.
        self.current().undo.push(Undo::Namespace(key, id.clone()));
        Ok(id)
    }

    /// Adds a namespace as [`network`](Self::network) does, for the caller, who
    /// can choose its ID in the guest. `adapters` has endpoints with the
    /// adapter IDs that they chose for them.
    pub(in crate::utility_vm) async fn attach_network(
        &mut self,
        namespace: &Guid,
        id_in_guest: Option<Guid>,
        adapters: &[(Guid, Guid)],
    ) -> Result<()> {
        self.start_attaching(&Key::Namespace(*namespace)).await?;
        self.add_network(namespace, id_in_guest, adapters).await
    }

    async fn add_network(
        &mut self,
        id: &Guid,
        id_in_guest: Option<Guid>,
        adapters: &[(Guid, Guid)],
    ) -> Result<()> {
        self.machine.require_agent()?;
        let id_in_guest = match (self.machine.guest, id_in_guest) {
            // The agent gives an ID to one container for good, and the next one
            // may need the same namespace.
            (Guest::Linux, id) => id.map_or_else(Guid::new, Ok)?,
            (Guest::Windows, None) => *id,
            (Guest::Windows, Some(_)) => {
                return Err(invalid("a namespace has the same ID in a Windows VM"));
            }
        };
        let (namespace, mut endpoints) = look_up(*id).await?;
        let known = namespace.endpoint_ids();
        if let Some((unknown, _)) = adapters.iter().find(|(id, _)| !known.contains(id)) {
            return Err(invalid(format!("the namespace has no endpoint {unknown}")));
        }
        sort(&mut endpoints, adapters);
        if self.machine.guest == Guest::Windows {
            let settings = to_value(&namespace);
            let resource = ModifyResourceType::NetworkNamespace;
            self.add_in_guest(resource, settings.clone(), settings)
                .await?;
        }
        let mut routes = BTreeSet::new();
        for endpoint in &endpoints {
            let adapter = match chosen(endpoint, adapters) {
                Some(index) => adapters[index].1,
                None => Guid::new()?,
            };
            match self.machine.guest {
                Guest::Windows => self.windows_adapter(&adapter, endpoint).await?,
                Guest::Linux => {
                    self.adapter(&adapter, endpoint).await?;
                    let settings = linux_adapter(&id_in_guest, &adapter, endpoint, &mut routes);
                    self.add_in_guest(ModifyResourceType::Network, settings.clone(), settings)
                        .await?;
                }
            }
        }
        let id_in_guest = Some(id_in_guest.to_string());
        self.finish_sharing(&Key::Namespace(*id), id_in_guest);
        Ok(())
    }

    async fn windows_adapter(
        &mut self,
        adapter: &Guid,
        endpoint: &HostComputeEndpoint,
    ) -> Result<()> {
        let step = |request_type, settings| {
            to_value(&NetworkModifySettingRequest {
                request_type,
                adapter_id: adapter.to_string(),
                settings,
            })
        };
        let network = ModifyResourceType::Network;
        // The guest learns the addresses before the adapter shows up.
        let addresses = step(Step::PreAdd, to_value(endpoint));
        let announce = in_guest(ModifyRequestType::Add, network.clone(), addresses);
        self.change(&announce, []).await?;
        self.adapter(adapter, endpoint).await?;
        let (add, remove) = (
            step(Step::Add, Value::Null),
            step(Step::Remove, Value::Null),
        );
        self.add_in_guest(network, add, remove).await
    }

    /// Adds a network adapter to the VM, which the guest doesn't use yet.
    async fn adapter(&mut self, adapter: &Guid, endpoint: &HostComputeEndpoint) -> Result<()> {
        let settings = to_value(&NetworkAdapter {
            endpoint_id: endpoint.id,
            mac_address: Some(endpoint.mac_address.clone()),
            ..NetworkAdapter::default()
        });
        let path = format!("VirtualMachine/Devices/NetworkAdapters/{adapter}");
        self.add(&path, settings.clone(), settings).await
    }
}

/// Which of the caller's choices is for `endpoint`.
fn chosen(endpoint: &HostComputeEndpoint, adapters: &[(Guid, Guid)]) -> Option<usize> {
    adapters.iter().position(|(id, _)| Some(*id) == endpoint.id)
}

/// Brings `endpoints` into the order in which a Linux guest numbers their
/// adapters, from `eth0`: what the caller chose first, then those whose names
/// say so, as network plugins name them.
fn sort(endpoints: &mut [HostComputeEndpoint], adapters: &[(Guid, Guid)]) {
    endpoints.sort_by_key(|endpoint| {
        let chosen = chosen(endpoint, adapters).unwrap_or(adapters.len());
        (chosen, !endpoint.name.ends_with("eth0"))
    });
}

/// What HCN knows about the namespace `id` and the endpoints in it. It may have to
/// finish something else first.
async fn look_up(id: Guid) -> Result<(HostComputeNamespace, Vec<HostComputeEndpoint>)> {
    run_blocking(move || {
        let namespace = Namespace::open(id)?.document()?;
        let endpoints = namespace.endpoint_ids().into_iter();
        let endpoints = endpoints.map(|id| Endpoint::open(id)?.document());
        let endpoints = endpoints.collect::<Result<_>>()?;
        Ok((namespace, endpoints))
    })
    .await
}

/// How the Linux agent wants to hear about an endpoint. `used` has the
/// destinations and metrics of the namespace's routes so far.
fn linux_adapter(
    namespace: &Guid,
    adapter: &Guid,
    endpoint: &HostComputeEndpoint,
    used: &mut BTreeSet<(String, u16)>,
) -> Value {
    let addresses = endpoint.ip_configurations.iter().map(
        |address| json!({ "IPAddress": address.ip_address, "PrefixLength": address.prefix_length }),
    );
    let routes = endpoint.routes.iter().map(|route| {
        let mut metric = route.metric;
        // Linux has no second route like this. The first one stays preferred,
        // also for IPv6, where 0 stands for 1024.
        while !used.insert((route.destination_prefix.clone(), metric)) {
            metric = metric.max(1024).wrapping_add(1);
        }
        json!({
            "NextHop": route.next_hop,
            "DestinationPrefix": route.destination_prefix,
            "Metric": metric,
        })
    });
    let overhead = endpoint.policies.iter().find_map(|policy| match policy {
        EndpointPolicy::EncapOverhead(policy) => Some(policy.overhead),
        _ => None,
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
        "EncapOverhead": overhead.unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netschema::{EncapOverheadPolicy, Route};

    fn endpoint(id: u128, name: &str) -> HostComputeEndpoint {
        HostComputeEndpoint {
            id: Some(Guid::from_u128(id)),
            name: name.to_owned(),
            ..HostComputeEndpoint::default()
        }
    }

    #[test]
    fn the_first_adapter_is_the_one_that_was_chosen() {
        let order = |adapters: &[u128]| {
            let names = ["a", "b_eth0", "c", "d"];
            let mut endpoints: Vec<_> = (1..)
                .zip(names)
                .map(|(id, name)| endpoint(id, name))
                .collect();
            let adapters = adapters
                .iter()
                .map(|&id| (Guid::from_u128(id), Guid::default()));
            sort(&mut endpoints, &adapters.collect::<Vec<_>>());
            let ids = endpoints
                .iter()
                .map(|endpoint| endpoint.id.unwrap().to_u128());
            ids.collect::<Vec<_>>()
        };
        assert_eq!(order(&[]), [2, 1, 3, 4]);
        assert_eq!(order(&[4, 3]), [4, 3, 2, 1]);
    }

    #[test]
    fn two_adapters_have_different_routes() {
        let route = |destination: &str, metric| Route {
            next_hop: "172.30.0.1".to_owned(),
            destination_prefix: destination.to_owned(),
            metric,
        };
        let endpoint = HostComputeEndpoint {
            routes: vec![route("0.0.0.0/0", 0), route("10.0.0.0/8", 7)],
            ..endpoint(1, "")
        };
        let mut used = BTreeSet::new();
        let mut metrics = || {
            let id = Guid::default();
            let adapter = linux_adapter(&id, &id, &endpoint, &mut used);
            [0, 1].map(|index| adapter["Routes"][index]["Metric"].as_u64().unwrap())
        };
        assert_eq!(metrics(), [0, 7]);
        assert_eq!(metrics(), [1025, 1025]);
        assert_eq!(metrics(), [1026, 1026]);
    }

    #[test]
    fn packets_have_room_for_encapsulation() {
        let mut endpoint = endpoint(1, "");
        let overhead = |endpoint: &HostComputeEndpoint| {
            let id = Guid::default();
            linux_adapter(&id, &id, endpoint, &mut BTreeSet::new())["EncapOverhead"].clone()
        };
        assert_eq!(overhead(&endpoint), 0);
        let policy = EncapOverheadPolicy { overhead: 50 };
        endpoint
            .policies
            .push(EndpointPolicy::EncapOverhead(policy));
        assert_eq!(overhead(&endpoint), 50);
    }
}
