// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Endpoints on a NAT network: their addresses, their policies, and a
//! container that the host reaches through one.

#![cfg(all(
    windows,
    feature = "containers",
    feature = "layers",
    feature = "sockets"
))]

mod common;
#[path = "common/nano.rs"]
mod nano;
#[path = "common/nat.rs"]
mod nat;
#[path = "common/socket.rs"]
#[allow(dead_code, reason = "this only copies the test program")]
mod socket;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use common::{temp_dir, windows_build};
use hcs_rs::codes;
use hcs_rs::computenetwork::{Endpoint, Network};
use hcs_rs::container::{Container, Stdio};
use hcs_rs::netschema::{
    EndpointPolicy, FiveTuple, HostComputeEndpoint, HostComputeNetwork, IpConfig, L4WfpProxyPolicy,
    Protocol, QosPolicy, RequestType,
};
use hcs_rs::serde_json::{self, Value};
use nat::Nat;

const TIMEOUT: Duration = Duration::from_secs(20);

#[test]
fn an_endpoint_has_two_address_families() {
    let address = |address: &str, prefix_length| IpConfig {
        ip_address: address.to_owned(),
        prefix_length,
    };
    let addresses = [
        address("198.18.77.4", 24),
        address("fd5e:7c1a:98d2::106", 120),
    ];
    let nat = Nat::with(|network, endpoint| {
        let mut ipv6 =
            HostComputeNetwork::nat("", "fd5e:7c1a:98d2::100/120", "fd5e:7c1a:98d2::101");
        network.ipams[0].subnets.append(&mut ipv6.ipams[0].subnets);
        network.schema_version = ipv6.schema_version;
        endpoint.ip_configurations = addresses.to_vec();
        endpoint.schema_version = ipv6.schema_version;
    });
    let document = Endpoint::open(nat.endpoint).unwrap().document().unwrap();
    assert_eq!(document.ip_configurations, addresses);
    nat.delete();
}

#[test]
fn an_endpoint_has_policies() {
    let port = EndpointPolicy::port_mapping(Protocol::TCP, 28077, 80);
    let bandwidth = EndpointPolicy::Qos(QosPolicy {
        maximum_outgoing_bandwidth_in_bytes: 10_000_000,
    });
    let nat = Nat::with(|_, endpoint| {
        endpoint.policies = vec![port.clone(), bandwidth.clone()];
    });
    let endpoint = Endpoint::open(nat.endpoint).unwrap();
    let policies = || endpoint.document().unwrap().policies;
    assert!(policies().contains(&port) && policies().contains(&bandwidth));

    let proxy = [EndpointPolicy::L4WfpProxy(L4WfpProxyPolicy {
        inbound_proxy_port: "80".to_owned(),
        outbound_proxy_port: "81".to_owned(),
        filter_tuple: FiveTuple {
            protocols: "6".to_owned(),
            remote_addresses: "10.0.0.4".to_owned(),
            priority: 8,
            ..FiveTuple::default()
        },
        ..L4WfpProxyPolicy::default()
    })];
    endpoint.change_policies(RequestType::Add, &proxy).unwrap();
    println!("{:#?}", policies());
    assert!(policies().contains(&proxy[0]));
    endpoint
        .change_policies(RequestType::Remove, &proxy)
        .unwrap();
    assert!(!policies().contains(&proxy[0]));

    // Two endpoints can't have the same port of the host.
    let network = Network::open(nat.network).unwrap();
    let mut other = HostComputeEndpoint::new("other");
    other.policies = vec![port];
    let error = network.add_endpoint(&other).unwrap_err();
    assert_eq!(error.code(), codes::HCN_E_PORT_ALREADY_EXISTS);
    // HCN chooses one that is free.
    other.policies = vec![EndpointPolicy::port_mapping(Protocol::TCP, 0, 80)];
    let other = network.add_endpoint(&other).unwrap().document().unwrap();
    let [EndpointPolicy::PortMapping(mapping)] = &other.policies[..] else {
        panic!("{:#?}", other.policies);
    };
    assert_ne!(mapping.external_port, 0);
    Endpoint::delete(other.id.unwrap()).unwrap();
    nat.delete();
}

/// Runs in the container.
#[test]
#[ignore = "for `the_host_reaches_a_container`"]
fn says_hello() {
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 80)).unwrap();
    println!("listening");
    for stream in listener.incoming() {
        stream.unwrap().write_all(b"hello").unwrap();
    }
}

/// What a program at `address` says.
fn hear(address: SocketAddr) -> String {
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

/// A program in a container listens on a port. The host reaches it at the
/// endpoint's address, and through a port of its own.
#[test]
fn the_host_reaches_a_container() {
    let port = 28078;
    let nat = Nat::with(|_, endpoint| {
        let mapping = EndpointPolicy::port_mapping(Protocol::TCP, port, 80);
        endpoint.policies.push(mapping);
    });
    let (_, top) = nano::image();
    let dir = temp_dir("port-mapping");
    let program = dir.join("program");
    std::fs::create_dir(&program).unwrap();
    socket::copy_program(&program);
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let mounted = sandbox.mount(&top.layer_data().unwrap()).unwrap();
    let id = format!("hcs-rs-test-port-mapping-{}", std::process::id());
    let container = Container::builder(&id)
        .map_directory(&program, r"C:\test", true)
        .network_namespace(nat.namespace)
        .create(mounted)
        .unwrap();
    container.start().unwrap();
    let mut server = container
        .command(r"C:\test\test.exe")
        .args(["--exact", "says_hello", "--ignored", "--nocapture"])
        .user("ContainerAdministrator")
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap()).lines();
    let listens = output.any(|line| line.unwrap().ends_with("listening"));
    let status = (!listens).then(|| server.wait().unwrap());
    assert_eq!(status, None, "the program in the container ended");

    let address: Ipv4Addr = nat.address.parse().unwrap();
    assert_eq!(hear((address, 80).into()), "hello");
    assert_eq!(hear((Ipv4Addr::LOCALHOST, port).into()), "hello");

    if windows_build() >= 26100 {
        let endpoint = Endpoint::open(nat.endpoint).unwrap();
        let addresses = endpoint.addresses(None).unwrap();
        println!("{addresses}");
        assert!(addresses.contains(&nat.address));
        let stats = endpoint.stats(None).unwrap();
        println!("{stats}");
        serde_json::from_str::<Value>(&stats).unwrap();
    }

    server.kill().unwrap();
    container.close().unwrap();
    nat.delete();
    std::fs::remove_dir_all(&dir).unwrap();
}
