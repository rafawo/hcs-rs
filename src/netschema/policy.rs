// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The policies that networks, subnets and endpoints can have.

use serde::{Deserialize, Serialize};
use winutils_rs::guid::Guid;

use super::flags;
use crate::schema::utils::is_default;

/// A policy this crate has no type for, as HCN gave it. Make one yourself to
/// send a policy that is missing here.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct UnknownPolicy {
    /// The kind of policy.
    #[serde(rename = "Type")]
    pub kind: String,
    /// Its settings.
    #[serde(default, skip_serializing_if = "is_default")]
    pub settings: serde_json::Value,
}

/// An IP protocol number, such as [`TCP`](Self::TCP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Protocol(pub u32);

impl Protocol {
    /// ICMP for IPv4.
    pub const ICMPV4: Self = Self(1);
    /// TCP.
    pub const TCP: Self = Self(6);
    /// UDP.
    pub const UDP: Self = Self(17);
    /// ICMP for IPv6.
    pub const ICMPV6: Self = Self(58);
}

/// A policy of an endpoint.
///
/// **Not tested**, apart from `PortMapping` and `Acl`. Of `Qos` and
/// `L4WfpProxy`, the tests only see that Windows takes them.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "Type", content = "Settings")]
#[non_exhaustive]
pub enum EndpointPolicy {
    /// Forwards a port of the host to the endpoint, on a NAT network.
    PortMapping(PortMappingPolicy),
    /// Allows or blocks traffic.
    #[serde(rename = "ACL")]
    Acl(AclPolicy),
    /// Limits the bandwidth.
    #[serde(rename = "QOS")]
    Qos(QosPolicy),
    /// Translates the addresses of outgoing traffic.
    #[serde(rename = "OutBoundNAT")]
    OutboundNat(OutboundNatPolicy),
    /// Routes a range of addresses.
    #[serde(rename = "SDNRoute")]
    SdnRoute(SdnRoutePolicy),
    /// Sends traffic through a proxy.
    L4Proxy(L4ProxyPolicy),
    /// Sends traffic through a proxy with the Windows Filtering Platform.
    /// Windows Server 2019 doesn't have this.
    #[serde(rename = "L4WFPPROXY")]
    L4WfpProxy(L4WfpProxyPolicy),
    /// Names the switch port.
    PortName(PortNamePolicy),
    /// Leaves room in packets for encapsulation.
    EncapOverhead(EncapOverheadPolicy),
    /// Sets up SR-IOV.
    Iov(IovPolicy),
    /// Sets the provider address of an overlay network.
    ProviderAddress(ProviderAddressPolicy),
    /// Limits the endpoint to a network adapter.
    InterfaceConstraint(InterfaceConstraintPolicy),
    /// A tier of ACL rules. Windows Server 2025 has this, Windows Server 2022
    /// doesn't.
    TierAcl(TierAclPolicy),
    /// A policy this crate doesn't know.
    #[serde(untagged)]
    Other(UnknownPolicy),
}

/// A policy of a network. **Not tested.**
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "Type", content = "Settings")]
#[non_exhaustive]
pub enum NetworkPolicy {
    /// Sets the source MAC address.
    SourceMacAddress(SourceMacAddressPolicy),
    /// Chooses the host's network adapter by its name.
    NetAdapterName(NetAdapterNamePolicy),
    /// Turns a virtual switch extension on or off.
    VSwitchExtension(VSwitchExtensionPolicy),
    /// Sets the MAC address of the distributed router.
    DrMacAddress(DrMacAddressPolicy),
    /// Turns automatic DNS on or off.
    #[serde(rename = "AutomaticDNS")]
    AutomaticDns(AutomaticDnsPolicy),
    /// Limits the network to a network adapter.
    InterfaceConstraint(InterfaceConstraintPolicy),
    /// Chooses the host's network adapter by its address.
    ProviderAddress(ProviderAddressPolicy),
    /// Routes to a subnet of an overlay network on another host.
    RemoteSubnetRoute(RemoteSubnetRoutePolicy),
    /// Lets the endpoints of an overlay network reach the host.
    HostRoute(HostRoutePolicy),
    /// Sets the VXLAN port. Windows Server 2019 doesn't have this.
    VxlanPort(VxlanPortPolicy),
    /// Defines a set of addresses that ACLs can refer to. Windows Server 2019
    /// doesn't have this.
    SetPolicy(SetPolicy),
    /// Sends traffic through a proxy.
    L4Proxy(L4ProxyPolicy),
    /// Puts the network on a virtual switch that is there already.
    LayerConstraint(LayerConstraintPolicy),
    /// Allows or blocks traffic. Windows Server 2025 has this, Windows
    /// Server 2022 doesn't.
    #[serde(rename = "NetworkACL")]
    NetworkAcl(AclPolicy),
    /// A policy this crate doesn't know.
    #[serde(untagged)]
    Other(UnknownPolicy),
}

/// A policy of a subnet. **Not tested.**
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "Type", content = "Settings")]
#[non_exhaustive]
pub enum SubnetPolicy {
    /// Isolates the subnet with a VLAN tag.
    #[serde(rename = "VLAN")]
    Vlan(IsolationPolicy),
    /// Isolates the subnet with a virtual subnet ID.
    #[serde(rename = "VSID")]
    Vsid(IsolationPolicy),
    /// A policy this crate doesn't know.
    #[serde(untagged)]
    Other(UnknownPolicy),
}

flags! {
    /// Options of an address translation.
    NatFlags {
        /// The host can use the virtual address too.
        const LOCAL_ROUTED_VIP = 1;
        /// The addresses are IPv6.
        const IPV6 = 2;
    }
}

/// What a rule does with traffic.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum Action {
    /// Lets it through.
    #[default]
    Allow,
    /// Drops it.
    Block,
    /// Leaves it to the next tier.
    Pass,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Which traffic a rule is about.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum Direction {
    /// Traffic to the endpoint.
    #[default]
    In,
    /// Traffic from the endpoint.
    Out,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What enforces a rule.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum RuleType {
    /// The virtual switch (VFP).
    #[default]
    Switch,
    /// The host's firewall (WFP).
    Host,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What a [`SetPolicy`] has.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[non_exhaustive]
pub enum SetPolicyType {
    /// Addresses.
    #[default]
    #[serde(rename = "IPSET")]
    IpSet,
    /// Other sets. Windows Server 2025 has this, Windows Server 2022 doesn't.
    #[serde(rename = "NESTEDIPSET")]
    NestedIpSet,
    /// A value this crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Forwards a port of the host to an endpoint.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct PortMappingPolicy {
    /// The protocol.
    #[serde(skip_serializing_if = "is_default")]
    pub protocol: Protocol,
    /// The port in the container.
    #[serde(skip_serializing_if = "is_default")]
    pub internal_port: u16,
    /// The port on the host. HCN chooses one if it is 0.
    #[serde(skip_serializing_if = "is_default")]
    pub external_port: u16,
    /// The host address to forward from, instead of all.
    #[serde(rename = "VIP", skip_serializing_if = "is_default")]
    pub vip: String,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: NatFlags,
}

/// A rule that allows or blocks traffic.
///
/// Once an endpoint has any rule, traffic that no rule allows is blocked, so
/// add rules that allow the rest.
///
/// Rules do nothing for VMs, and containers in them, on NAT and transparent
/// networks: HCN takes the rules, but [can't enforce them there]. Give a VM
/// that must not reach something no network instead.
///
/// [can't enforce them there]: https://learn.microsoft.com/virtualization/windowscontainers/container-networking/network-isolation-security
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct AclPolicy {
    /// The protocol numbers, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub protocols: String,
    /// What to do with the traffic.
    pub action: Action,
    /// Which way the traffic goes.
    pub direction: Direction,
    /// The endpoint's addresses or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub local_addresses: String,
    /// The other end's addresses or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub remote_addresses: String,
    /// The endpoint's ports or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub local_ports: String,
    /// The other end's ports or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub remote_ports: String,
    /// What enforces the rule. HCN chooses if it is `None`.
    #[serde(skip_serializing_if = "is_default")]
    pub rule_type: Option<RuleType>,
    /// The order of the rule: lower numbers come first.
    #[serde(skip_serializing_if = "is_default")]
    pub priority: u16,
}

/// Limits the bandwidth of an endpoint.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct QosPolicy {
    /// The most bytes to send per second.
    pub maximum_outgoing_bandwidth_in_bytes: u64,
}

/// Translates the addresses of an endpoint's outgoing traffic.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct OutboundNatPolicy {
    /// The source address to use, instead of the host's.
    #[serde(rename = "VirtualIP", skip_serializing_if = "is_default")]
    pub virtual_ip: String,
    /// Destination ranges that are not translated.
    #[serde(skip_serializing_if = "is_default")]
    pub exceptions: Vec<String>,
    /// The only destination ranges that are translated, if any.
    #[serde(skip_serializing_if = "is_default")]
    pub destinations: Vec<String>,
    /// Options.
    #[serde(skip_serializing_if = "is_default")]
    pub flags: NatFlags,
    /// The most ports to use.
    #[serde(skip_serializing_if = "is_default")]
    pub max_port_pool_usage: u16,
}

/// Routes a range of addresses.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct SdnRoutePolicy {
    /// The range, such as `10.0.0.0/8`.
    #[serde(skip_serializing_if = "is_default")]
    pub destination_prefix: String,
    /// The gateway.
    #[serde(skip_serializing_if = "is_default")]
    pub next_hop: String,
    /// Whether to encapsulate the traffic.
    #[serde(skip_serializing_if = "is_default")]
    pub need_encap: bool,
}

/// Sends traffic through a proxy.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct L4ProxyPolicy {
    /// The addresses to redirect.
    #[serde(rename = "IP", skip_serializing_if = "is_default")]
    pub ip: String,
    /// The ports to redirect.
    #[serde(skip_serializing_if = "is_default")]
    pub port: String,
    /// The protocol.
    #[serde(skip_serializing_if = "is_default")]
    pub protocol: Protocol,
    /// Addresses to leave alone.
    #[serde(skip_serializing_if = "is_default")]
    pub exceptions: Vec<String>,
    /// The proxy, as an address and port.
    pub destination: String,
    /// Whether to translate addresses.
    #[serde(rename = "OutboundNAT", skip_serializing_if = "is_default")]
    pub outbound_nat: bool,
}

/// The traffic an [`L4WfpProxyPolicy`] is about.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct FiveTuple {
    /// The protocol numbers, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub protocols: String,
    /// The endpoint's addresses or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub local_addresses: String,
    /// The other end's addresses or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub remote_addresses: String,
    /// The endpoint's ports or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub local_ports: String,
    /// The other end's ports or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub remote_ports: String,
    /// The order of the rule: lower numbers come first.
    #[serde(skip_serializing_if = "is_default")]
    pub priority: u16,
}

/// Traffic that skips a proxy.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct ProxyExceptions {
    /// Addresses.
    #[serde(skip_serializing_if = "is_default")]
    pub ip_address_exceptions: Vec<String>,
    /// Ports.
    #[serde(skip_serializing_if = "is_default")]
    pub port_exceptions: Vec<String>,
}

/// Sends traffic through a proxy with the Windows Filtering Platform.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct L4WfpProxyPolicy {
    /// The proxy's port for incoming traffic.
    #[serde(skip_serializing_if = "is_default")]
    pub inbound_proxy_port: String,
    /// The proxy's port for outgoing traffic.
    #[serde(skip_serializing_if = "is_default")]
    pub outbound_proxy_port: String,
    /// The traffic to redirect.
    #[serde(skip_serializing_if = "is_default")]
    pub filter_tuple: FiveTuple,
    /// The proxy's user, whose traffic is left alone.
    #[serde(rename = "UserSID", skip_serializing_if = "is_default")]
    pub user_sid: String,
    /// Incoming traffic to leave alone.
    #[serde(skip_serializing_if = "is_default")]
    pub inbound_exceptions: ProxyExceptions,
    /// Outgoing traffic to leave alone.
    #[serde(skip_serializing_if = "is_default")]
    pub outbound_exceptions: ProxyExceptions,
}

/// Names a switch port.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct PortNamePolicy {
    /// The name.
    #[serde(skip_serializing_if = "is_default")]
    pub name: String,
}

/// Leaves room in packets for encapsulation.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct EncapOverheadPolicy {
    /// The number of bytes.
    #[serde(skip_serializing_if = "is_default")]
    pub overhead: u16,
}

/// Sets up SR-IOV for an endpoint.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct IovPolicy {
    /// The weight, up to 100. 0 turns it off.
    #[serde(skip_serializing_if = "is_default")]
    pub iov_offload_weight: u32,
    /// The number of queue pairs.
    #[serde(skip_serializing_if = "is_default")]
    pub queue_pairs_requested: u32,
    /// The interrupt moderation.
    #[serde(skip_serializing_if = "is_default")]
    pub interrupt_moderation: u32,
}

/// A provider address.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct ProviderAddressPolicy {
    /// The address.
    #[serde(skip_serializing_if = "is_default")]
    pub provider_address: String,
}

/// Chooses a network adapter of the host by any of these.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct InterfaceConstraintPolicy {
    /// Its ID.
    #[serde(skip_serializing_if = "is_default")]
    pub interface_guid: Option<Guid>,
    /// Its LUID.
    #[serde(skip_serializing_if = "is_default")]
    pub interface_luid: u64,
    /// Its index.
    #[serde(skip_serializing_if = "is_default")]
    pub interface_index: u32,
    /// Its media type.
    #[serde(skip_serializing_if = "is_default")]
    pub interface_media_type: u32,
    /// Its name, such as `Ethernet`.
    #[serde(skip_serializing_if = "is_default")]
    pub interface_alias: String,
    /// Its description.
    #[serde(skip_serializing_if = "is_default")]
    pub interface_description: String,
}

/// A source MAC address.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct SourceMacAddressPolicy {
    /// The address.
    #[serde(skip_serializing_if = "is_default")]
    pub source_mac_address: String,
}

/// A network adapter's name.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct NetAdapterNamePolicy {
    /// The name, such as `Ethernet`.
    #[serde(skip_serializing_if = "is_default")]
    pub network_adapter_name: String,
}

/// Turns a virtual switch extension on or off.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct VSwitchExtensionPolicy {
    /// The extension.
    #[serde(rename = "ExtensionID", skip_serializing_if = "is_default")]
    pub extension_id: String,
    /// Whether it is on.
    pub enable: bool,
}

/// The MAC address of a distributed router.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct DrMacAddressPolicy {
    /// The address.
    #[serde(skip_serializing_if = "is_default")]
    pub address: String,
}

/// Turns automatic DNS on or off.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct AutomaticDnsPolicy {
    /// Whether it is on.
    pub enable: bool,
}

/// The virtual switch a network is on.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct LayerConstraintPolicy {
    /// The switch's layer ID. Each network that is on the switch already has it
    /// in its document, as `health["Extra"]["LayeredOn"]`.
    #[serde(skip_serializing_if = "is_default")]
    pub layer_id: String,
}

/// Isolates a subnet.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct IsolationPolicy {
    /// The VLAN or virtual subnet ID.
    pub isolation_id: u32,
}

/// A route to a subnet on another host.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct RemoteSubnetRoutePolicy {
    /// The subnet, such as `10.1.2.0/24`.
    pub destination_prefix: String,
    /// Its virtual subnet ID.
    pub isolation_id: u32,
    /// The other host's address.
    pub provider_address: String,
    /// The MAC address of the other host's router.
    pub distributed_router_mac_address: String,
}

/// Lets the endpoints of an overlay network reach the host. There is nothing to
/// set.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostRoutePolicy {}

/// A set of addresses that ACLs can refer to.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct SetPolicy {
    /// Its ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it has.
    pub policy_type: SetPolicyType,
    /// The addresses or sets, separated by commas.
    pub values: String,
}

/// The VXLAN port.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct VxlanPortPolicy {
    /// The port.
    pub port: u16,
}

/// A rule in a [`TierAclPolicy`].
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct TierAclRule {
    /// Its ID.
    #[serde(skip_serializing_if = "is_default")]
    pub id: String,
    /// The protocol numbers, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub protocols: String,
    /// What to do with the traffic.
    pub tier_acl_rule_action: Action,
    /// The endpoint's addresses or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub local_addresses: String,
    /// The other end's addresses or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub remote_addresses: String,
    /// The endpoint's ports or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub local_ports: String,
    /// The other end's ports or ranges, separated by commas. Empty is any.
    #[serde(skip_serializing_if = "is_default")]
    pub remote_ports: String,
    /// The order of the rule: lower numbers come first.
    #[serde(skip_serializing_if = "is_default")]
    pub priority: u16,
}

/// A tier of ACL rules. The tiers apply in order.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct TierAclPolicy {
    /// Its name.
    pub name: String,
    /// Which way the traffic goes.
    pub direction: Direction,
    /// Its place among the tiers.
    pub order: u16,
    /// The rules.
    #[serde(skip_serializing_if = "is_default")]
    pub tier_acl_rules: Vec<TierAclRule>,
}

impl EndpointPolicy {
    /// Forwards `external_port` of the host to `internal_port` in the
    /// container.
    pub fn port_mapping(protocol: Protocol, external_port: u16, internal_port: u16) -> Self {
        Self::PortMapping(PortMappingPolicy {
            protocol,
            internal_port,
            external_port,
            ..PortMappingPolicy::default()
        })
    }
}
