// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The JSON documents of the
//! [HCN schema](https://learn.microsoft.com/virtualization/api/hcn/hns_schema),
//! which the calls in `computenetwork` take and return.
//!
//! Field names follow the schema. A field with its default value is left out
//! of the JSON. A value HCN returns that has no type here, such as a new kind of
//! policy, is kept as an `Other` variant.
//!
//! A field that isn't here is dropped when a document is read. If Windows has
//! newer settings than this crate, a document that is read, changed and sent
//! back loses them, and a rule may then allow more than before. To keep them,
//! change the JSON instead, with `properties` and `modify`.
//!
//! ```
//! use hcs_rs::netschema::{EndpointPolicy, HostComputeEndpoint, HostComputeNetwork, Protocol};
//!
//! // Containers with addresses in 172.30.0.0/24, behind the host's.
//! let network = HostComputeNetwork::nat("web", "172.30.0.0/24", "172.30.0.1");
//! let mut endpoint = HostComputeEndpoint::new("web-1");
//! let web = EndpointPolicy::port_mapping(Protocol::TCP, 8080, 80);
//! endpoint.policies.push(web);
//! println!("{}", hcs_rs::serde_json::to_string_pretty(&network)?);
//! # Ok::<(), hcs_rs::serde_json::Error>(())
//! ```

mod policy;

use serde::{Deserialize, Serialize};
use winutils_rs::guid::Guid;

pub use policy::*;

use crate::schema::utils::is_default;

/// Defines a set of flags that serializes as a number and keeps bits it
/// doesn't know.
macro_rules! flags {
    ($(#[doc = $doc:literal])* $name:ident { $($(#[doc = $flag_doc:literal])* const $flag:ident = $value:literal;)* }) => {
        bitflags::bitflags! {
            $(#[doc = $doc])*
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
            pub struct $name: u32 {
                $($(#[doc = $flag_doc])* const $flag = $value;)*
                // Flags this crate doesn't know are kept.
                const _ = !0;
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_u32(self.bits())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                u32::deserialize(deserializer).map(Self::from_bits_retain)
            }
        }
    };
}
use flags;

/// The schema version of an HCN document, 2.0 by default. Networks and
/// endpoints with IPv6 addresses need 2.2, which Windows Server 2019 doesn't
/// have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SchemaVersion {
    /// The major version.
    pub major: u32,
    /// The minor version.
    pub minor: u32,
}

impl Default for SchemaVersion {
    fn default() -> Self {
        Self { major: 2, minor: 0 }
    }
}

/// How a network connects its endpoints.
///
/// **Not tested**, apart from `Nat` and `Private`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum NetworkType {
    /// To each other and to the outside through the host's address.
    #[default]
    #[serde(rename = "NAT")]
    Nat,
    /// To the host's physical network, each with its own address there.
    Transparent,
    /// To the host's physical network, all with the host's MAC address.
    L2Bridge,
    /// As `L2Bridge`, with all traffic sent to the physical host. For Azure.
    L2Tunnel,
    /// To endpoints on other hosts, with VXLAN.
    Overlay,
    /// Only to each other.
    Private,
    /// To each other and the host.
    Internal,
    /// To the outside through Internet Connection Sharing, as the Default Switch does.
    #[serde(rename = "ICS")]
    Ics,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

flags! {
    /// Options of a network.
    NetworkFlags {
        /// The network goes away when the host restarts.
        const ENABLE_NON_PERSISTENT = 8;
        /// The host has no address on the network. Windows Server 2025 has
        /// this, Windows Server 2022 doesn't.
        const DISABLE_HOST_PORT = 1024;
        /// Endpoints can use SR-IOV.
        const ENABLE_IOV = 8192;
    }
}

flags! {
    /// Options of a subnet.
    SubnetFlags {
        /// The gateway may have the host's own address.
        const DO_NOT_RESERVE_GATEWAY_ADDRESS = 1;
    }
}

flags! {
    /// Options of an endpoint.
    EndpointFlags {
        /// The endpoint is on another host.
        const REMOTE_ENDPOINT = 1;
    }
}

/// DNS settings.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Dns {
    /// The domain.
    #[serde(skip_serializing_if = "is_default")]
    pub domain: String,
    /// The suffixes to try for short names.
    #[serde(skip_serializing_if = "is_default")]
    pub search: Vec<String>,
    /// The servers' addresses.
    #[serde(skip_serializing_if = "is_default")]
    pub server_list: Vec<String>,
    /// Resolver options.
    #[serde(skip_serializing_if = "is_default")]
    pub options: Vec<String>,
}

/// A route.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Route {
    /// The gateway.
    #[serde(skip_serializing_if = "is_default")]
    pub next_hop: String,
    /// The addresses it is for, such as `0.0.0.0/0` for all.
    #[serde(skip_serializing_if = "is_default")]
    pub destination_prefix: String,
    /// Its cost: lower is preferred.
    #[serde(skip_serializing_if = "is_default")]
    pub metric: u16,
}

/// A range of addresses for endpoints.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Subnet {
    /// The range, such as `172.30.0.0/24`.
    #[serde(skip_serializing_if = "is_default")]
    pub ip_address_prefix: String,
    /// Its policies.
    #[serde(skip_serializing_if = "is_default")]
    pub policies: Vec<SubnetPolicy>,
    /// The routes endpoints get, one of them for all addresses: `0.0.0.0/0` or
    /// `::/0`.
    #[serde(skip_serializing_if = "is_default")]
    pub routes: Vec<Route>,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: SubnetFlags,
}

/// Who gives endpoints their addresses.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum IpamType {
    /// HCN, from the subnets.
    #[default]
    Static,
    /// A DHCP server on the network.
    #[serde(rename = "DHCP")]
    Dhcp,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How endpoints get their addresses.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Ipam {
    /// Who gives them.
    #[serde(rename = "Type")]
    pub ipam_type: IpamType,
    /// The ranges to use.
    #[serde(skip_serializing_if = "is_default")]
    pub subnets: Vec<Subnet>,
}

/// A range of MAC addresses.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct MacRange {
    /// The first, such as `00-15-5D-52-C0-00`.
    #[serde(skip_serializing_if = "is_default")]
    pub start_mac_address: String,
    /// The last.
    #[serde(skip_serializing_if = "is_default")]
    pub end_mac_address: String,
}

/// The MAC addresses for endpoints.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct MacPool {
    /// The ranges to use.
    #[serde(skip_serializing_if = "is_default")]
    pub ranges: Vec<MacRange>,
}

/// A network.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostComputeNetwork {
    /// The ID. HCN fills it in.
    #[serde(rename = "ID", skip_serializing_if = "is_default")]
    pub id: Option<Guid>,
    /// The name. Several networks can have the same one.
    #[serde(skip_serializing_if = "is_default")]
    pub name: String,
    /// How it connects its endpoints.
    #[serde(rename = "Type")]
    pub network_type: NetworkType,
    /// Its policies.
    #[serde(skip_serializing_if = "is_default")]
    pub policies: Vec<NetworkPolicy>,
    /// The MAC addresses for endpoints.
    #[serde(skip_serializing_if = "is_default")]
    pub mac_pool: MacPool,
    /// The DNS settings endpoints get.
    #[serde(skip_serializing_if = "is_default")]
    pub dns: Dns,
    /// How endpoints get their addresses.
    #[serde(skip_serializing_if = "is_default")]
    pub ipams: Vec<Ipam>,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: NetworkFlags,
    /// The state HCN reports.
    #[serde(skip_serializing_if = "is_default")]
    pub health: serde_json::Value,
    /// The schema version of the document.
    pub schema_version: SchemaVersion,
}

/// An address of an endpoint.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct IpConfig {
    /// The address.
    #[serde(skip_serializing_if = "is_default")]
    pub ip_address: String,
    /// The length of its subnet's prefix.
    #[serde(skip_serializing_if = "is_default")]
    pub prefix_length: u8,
}

/// An endpoint of a network.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostComputeEndpoint {
    /// The ID. HCN fills it in.
    #[serde(rename = "ID", skip_serializing_if = "is_default")]
    pub id: Option<Guid>,
    /// The name.
    #[serde(skip_serializing_if = "is_default")]
    pub name: String,
    /// The network it is on. [`Network::add_endpoint`] fills it in.
    ///
    /// [`Network::add_endpoint`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/computenetwork/struct.Network.html#method.add_endpoint
    #[serde(skip_serializing_if = "is_default")]
    pub host_compute_network: Option<Guid>,
    /// The namespace it is in. Only HCN sets it.
    #[serde(skip_serializing_if = "is_default")]
    pub host_compute_namespace: Option<Guid>,
    /// Its policies.
    #[serde(skip_serializing_if = "is_default")]
    pub policies: Vec<EndpointPolicy>,
    /// Its addresses. HCN chooses one if there are none.
    #[serde(skip_serializing_if = "is_default")]
    pub ip_configurations: Vec<IpConfig>,
    /// Its DNS settings, instead of the network's.
    #[serde(skip_serializing_if = "is_default")]
    pub dns: Dns,
    /// Its routes, instead of the subnet's.
    #[serde(skip_serializing_if = "is_default")]
    pub routes: Vec<Route>,
    /// Its MAC address. HCN chooses one if it is empty.
    #[serde(skip_serializing_if = "is_default")]
    pub mac_address: String,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: EndpointFlags,
    /// The state HCN reports.
    #[serde(skip_serializing_if = "is_default")]
    pub health: serde_json::Value,
    /// The schema version of the document.
    pub schema_version: SchemaVersion,
}

/// Where a namespace is.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum NamespaceType {
    /// On the host.
    #[default]
    Host,
    /// The host's own.
    HostDefault,
    /// In a VM.
    Guest,
    /// A VM's own.
    GuestDefault,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Something in a namespace.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "Type", content = "Data")]
#[non_exhaustive]
pub enum NamespaceResource {
    /// An endpoint.
    Endpoint(ResourceId),
    /// A container, by its HCS ID.
    Container(ResourceId),
    /// A resource this crate doesn't know.
    #[serde(untagged)]
    Other(serde_json::Value),
}

/// The ID of a [`NamespaceResource`].
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct ResourceId {
    /// The ID.
    #[serde(rename = "ID", alias = "Id")]
    pub id: String,
}

/// A network namespace, which keeps the networking of a container apart.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostComputeNamespace {
    /// The ID. HCN fills it in.
    #[serde(rename = "ID", skip_serializing_if = "is_default")]
    pub id: Option<Guid>,
    /// The network compartment's number.
    #[serde(skip_serializing_if = "is_default")]
    pub namespace_id: u32,
    /// Where it is.
    #[serde(rename = "Type", skip_serializing_if = "is_default")]
    pub namespace_type: NamespaceType,
    /// What is in it.
    #[serde(skip_serializing_if = "is_default")]
    pub resources: Vec<NamespaceResource>,
    /// The schema version of the document.
    pub schema_version: SchemaVersion,
}

flags! {
    /// Options of a load balancer.
    LoadBalancerFlags {
        /// Replies go to the client directly.
        const DIRECT_SERVER_RETURN = 1;
        /// The addresses are IPv6.
        const IPV6 = 2;
    }
}

flags! {
    /// Options of a [`LoadBalancerPortMapping`].
    PortMappingFlags {
        /// Only for clients inside the cluster.
        const INTERNAL = 1;
        /// The host can use the virtual address too.
        const LOCAL_ROUTED_VIP = 2;
        /// Direct server return for node ports.
        const USE_MUX = 4;
        /// Packets keep the virtual address as their destination.
        const PRESERVE_DIP = 8;
    }
}

/// How a load balancer chooses an endpoint. Windows Server 2019 only has
/// [`CONNECTION`](Self::CONNECTION).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Distribution(pub u32);

impl Distribution {
    /// For each connection.
    pub const CONNECTION: Self = Self(0);
    /// By the client's address and the protocol.
    pub const SOURCE_IP_PROTOCOL: Self = Self(1);
    /// By the client's address.
    pub const SOURCE_IP: Self = Self(2);
}

/// A port that a load balancer serves.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct LoadBalancerPortMapping {
    /// The protocol.
    #[serde(skip_serializing_if = "is_default")]
    pub protocol: Protocol,
    /// The endpoints' port.
    #[serde(skip_serializing_if = "is_default")]
    pub internal_port: u16,
    /// The load balancer's port.
    #[serde(skip_serializing_if = "is_default")]
    pub external_port: u16,
    /// How an endpoint is chosen.
    #[serde(skip_serializing_if = "is_default")]
    pub distribution_type: Distribution,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: PortMappingFlags,
}

/// A load balancer.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostComputeLoadBalancer {
    /// The ID. HCN fills it in.
    #[serde(rename = "ID", skip_serializing_if = "is_default")]
    pub id: Option<Guid>,
    /// The endpoints it chooses from.
    #[serde(skip_serializing_if = "is_default")]
    pub host_compute_endpoints: Vec<Guid>,
    /// The source address the endpoints see.
    #[serde(rename = "SourceVIP", skip_serializing_if = "is_default")]
    pub source_vip: String,
    /// The addresses clients connect to. Empty is the host's.
    #[serde(rename = "FrontendVIPs", skip_serializing_if = "is_default")]
    pub frontend_vips: Vec<String>,
    /// The ports.
    #[serde(skip_serializing_if = "is_default")]
    pub port_mappings: Vec<LoadBalancerPortMapping>,
    /// The schema version of the document.
    pub schema_version: SchemaVersion,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: LoadBalancerFlags,
}

/// A route of a software-defined network.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostComputeRoute {
    /// The ID. HCN fills it in.
    #[serde(rename = "ID", skip_serializing_if = "is_default")]
    pub id: Option<Guid>,
    /// The endpoints that use it.
    #[serde(skip_serializing_if = "is_default")]
    pub host_compute_endpoints: Vec<Guid>,
    /// Which addresses it is for, and where it leads.
    #[serde(skip_serializing_if = "is_default")]
    pub setting: Vec<SdnRoutePolicy>,
    /// The schema version of the document.
    pub schema_version: SchemaVersion,
}

flags! {
    /// What a [`HostComputeQuery`] returns.
    QueryFlags {
        /// All properties, not only the usual ones.
        const DETAILED = 1;
    }
}

/// Which objects to list, and how much of them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostComputeQuery {
    /// The schema version of the query.
    pub schema_version: SchemaVersion,
    /// How much to return.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: QueryFlags,
    /// The properties that objects must have, as a JSON object in a string.
    #[serde(skip_serializing_if = "is_default")]
    pub filter: String,
}

impl HostComputeQuery {
    /// Every object.
    pub fn all() -> Self {
        Self::default()
    }

    /// Only the objects whose property `name` is `value`.
    pub fn with(name: &str, value: &str) -> Self {
        Self {
            filter: serde_json::json!({ name: value }).to_string(),
            ..Self::default()
        }
    }

    /// The networks or endpoints named `name`.
    pub fn by_name(name: &str) -> Self {
        Self::with("Name", name)
    }

    /// The endpoints on a network.
    pub fn on_network(id: Guid) -> Self {
        // The filter uses the name from version 1 of the schema.
        Self::with("VirtualNetwork", &id.to_string())
    }
}

/// What a [`ModifyRequest`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[non_exhaustive]
pub enum RequestType {
    /// Adds the settings.
    Add,
    /// Removes them.
    Remove,
    /// Replaces what is there with them.
    Update,
    /// Applies what is there again.
    Refresh,
}

/// A change to a network, an endpoint or a namespace.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ModifyRequest {
    /// What to change: `Policy`, `DNS`, `Extension`, `Port`, `Endpoint` or
    /// `Container`.
    pub resource_type: String,
    /// What to do with it.
    pub request_type: RequestType,
    /// The settings, whose type depends on `resource_type`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub settings: serde_json::Value,
}

impl HostComputeNetwork {
    /// A NAT network: containers with addresses in `subnet`, such as
    /// `172.30.0.0/24`, reach the outside through the host, which has the
    /// address `gateway` in it.
    ///
    /// An IPv6 subnet needs schema version 2.2, which this sets. Set it in the
    /// documents of its endpoints, too.
    pub fn nat(name: &str, subnet: &str, gateway: &str) -> Self {
        let (everywhere, minor) = if subnet.contains(':') {
            ("::/0", 2)
        } else {
            ("0.0.0.0/0", 0)
        };
        Self {
            name: name.to_owned(),
            ipams: vec![Ipam {
                subnets: vec![Subnet {
                    ip_address_prefix: subnet.to_owned(),
                    routes: vec![Route {
                        next_hop: gateway.to_owned(),
                        destination_prefix: everywhere.to_owned(),
                        ..Route::default()
                    }],
                    ..Subnet::default()
                }],
                ..Ipam::default()
            }],
            schema_version: SchemaVersion { major: 2, minor },
            ..Self::default()
        }
    }
}

impl HostComputeEndpoint {
    /// An endpoint for which HCN chooses the addresses.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..Self::default()
        }
    }
}

impl HostComputeNamespace {
    /// The IDs of the endpoints in it.
    pub fn endpoint_ids(&self) -> Vec<Guid> {
        self.resources
            .iter()
            .filter_map(|resource| match resource {
                NamespaceResource::Endpoint(endpoint) => endpoint.id.parse().ok(),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nat_network() {
        let network = HostComputeNetwork::nat("web", "172.30.0.0/24", "172.30.0.1");
        let document = serde_json::to_value(&network).unwrap();
        assert_eq!(
            document,
            json!({
                "Name": "web",
                "Type": "NAT",
                "Ipams": [{
                    "Type": "Static",
                    "Subnets": [{
                        "IpAddressPrefix": "172.30.0.0/24",
                        "Routes": [{"NextHop": "172.30.0.1", "DestinationPrefix": "0.0.0.0/0"}],
                    }],
                }],
                "SchemaVersion": {"Major": 2, "Minor": 0},
            })
        );
        let back: HostComputeNetwork = serde_json::from_value(document).unwrap();
        assert_eq!(back, network);

        let network = HostComputeNetwork::nat("web", "fd00::100/120", "fd00::101");
        let document = serde_json::to_value(&network).unwrap();
        assert_eq!(
            document["Ipams"][0]["Subnets"][0]["Routes"],
            json!([{"NextHop": "fd00::101", "DestinationPrefix": "::/0"}])
        );
        assert_eq!(document["SchemaVersion"], json!({"Major": 2, "Minor": 2}));
    }

    #[test]
    fn policies() {
        let known = json!([
            {"Type": "PortMapping", "Settings": {"Protocol": 6, "InternalPort": 80, "ExternalPort": 8080}},
            {"Type": "ACL", "Settings": {"Protocols": "6", "Action": "Allow", "Direction": "In", "RuleType": "Switch", "Priority": 200}},
            {"Type": "OutBoundNAT", "Settings": {"VirtualIP": "10.0.0.4", "Flags": 1}},
        ]);
        let policies: Vec<EndpointPolicy> = serde_json::from_value(known.clone()).unwrap();
        assert_eq!(
            policies[0],
            EndpointPolicy::port_mapping(Protocol::TCP, 8080, 80)
        );
        assert!(matches!(&policies[1], EndpointPolicy::Acl(acl) if acl.priority == 200));
        assert!(
            matches!(&policies[2], EndpointPolicy::OutboundNat(nat) if nat.flags == NatFlags::LOCAL_ROUTED_VIP)
        );
        assert_eq!(serde_json::to_value(&policies).unwrap(), known);

        // What this crate doesn't know comes back unchanged.
        let unknown = json!([{"Type": "New", "Settings": {"A": 1}}, {"Type": "Bare"}]);
        let policies: Vec<EndpointPolicy> = serde_json::from_value(unknown.clone()).unwrap();
        assert!(matches!(&policies[0], EndpointPolicy::Other(policy) if policy.kind == "New"));
        assert_eq!(serde_json::to_value(&policies).unwrap(), unknown);
        let kind: NetworkType = serde_json::from_value(json!("Mirrored")).unwrap();
        assert_eq!(kind, NetworkType::Other("Mirrored".to_owned()));
        let flags: NetworkFlags = serde_json::from_value(json!(8 | 1 << 20)).unwrap();
        assert!(flags.contains(NetworkFlags::ENABLE_NON_PERSISTENT));
        assert_eq!(serde_json::to_value(flags).unwrap(), json!(8 | 1 << 20));
    }

    #[test]
    fn network_policies() {
        let known = json!([
            {"Type": "HostRoute", "Settings": {}},
            {"Type": "RemoteSubnetRoute", "Settings": {
                "DestinationPrefix": "10.1.2.0/24",
                "IsolationId": 70000,
                "ProviderAddress": "10.0.0.5",
                "DistributedRouterMacAddress": "00-15-5D-52-C0-00",
            }},
        ]);
        let policies: Vec<NetworkPolicy> = serde_json::from_value(known.clone()).unwrap();
        assert!(matches!(&policies[0], NetworkPolicy::HostRoute(_)));
        assert!(matches!(
            &policies[1],
            NetworkPolicy::RemoteSubnetRoute(route) if route.isolation_id == 70000
        ));
        assert_eq!(serde_json::to_value(&policies).unwrap(), known);
    }

    #[test]
    fn any_field_can_be_missing() {
        let document = json!({"SchemaVersion": {"Major": 2}});
        let network: HostComputeNetwork = serde_json::from_value(document).unwrap();
        assert_eq!(network, HostComputeNetwork::default());
    }

    #[test]
    fn namespace_resources() {
        let namespace: HostComputeNamespace = serde_json::from_value(json!({
            "ID": "910f7d92-ba2d-4c3f-98ae-7c0ac590d2dc",
            "NamespaceId": 2,
            "Resources": [
                {"Type": "Container", "Data": {"ID": "web"}},
                {"Type": "Endpoint", "Data": {"Id": "6C38FC5E-293F-4E92-8A66-DFB24AE532D3"}},
                {"Type": "New", "Data": 1},
            ],
            "SchemaVersion": {"Major": 2, "Minor": 0},
        }))
        .unwrap();
        // HCN leaves this type out.
        assert_eq!(namespace.namespace_type, NamespaceType::Host);
        assert_eq!(
            namespace.endpoint_ids(),
            [Guid::from_u128(0x6c38fc5e_293f_4e92_8a66_dfb24ae532d3)]
        );
    }

    #[test]
    fn routes() {
        let document = json!({
            "ID": "910f7d92-ba2d-4c3f-98ae-7c0ac590d2dc",
            "HostComputeEndpoints": ["6c38fc5e-293f-4e92-8a66-dfb24ae532d3"],
            "Setting": [{
                "DestinationPrefix": "10.1.0.0/16",
                "NextHop": "192.168.100.5",
                "NeedEncap": true,
            }],
            "SchemaVersion": {"Major": 2, "Minor": 0},
        });
        let route: HostComputeRoute = serde_json::from_value(document.clone()).unwrap();
        assert_eq!(route.setting[0].destination_prefix, "10.1.0.0/16");
        assert_eq!(serde_json::to_value(&route).unwrap(), document);
    }

    #[test]
    fn queries() {
        assert_eq!(
            serde_json::to_value(HostComputeQuery::by_name("nat")).unwrap(),
            json!({"SchemaVersion": {"Major": 2, "Minor": 0}, "Filter": r#"{"Name":"nat"}"#})
        );
    }
}
