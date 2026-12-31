// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! A NAT network with a container on it, which talks to the host.

use std::io::{Read, Write};
use std::net::TcpListener;

use hcs_rs::computenetwork::{Endpoint, Namespace, Network};
use hcs_rs::container::Container;
use hcs_rs::netschema::{
    HostComputeEndpoint, HostComputeNamespace, HostComputeNetwork, HostComputeQuery,
};
use winutils_rs::guid::Guid;

/// In the range reserved for testing. Windows picks random parts of the
/// private ranges for networks of its own.
const SUBNET: &str = "198.18.77.0/24";
const HOST: &str = "198.18.77.1";

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// A network with one endpoint, in a namespace for one container.
pub struct Nat {
    network: Guid,
    endpoint: Guid,
    address: String,
    pub namespace: Guid,
    _rule: FirewallRule,
}

impl Nat {
    pub fn new() -> Self {
        let name = format!("hcs-rs-nat-{}", std::process::id());
        let network = Network::create_from(&HostComputeNetwork::nat(&name, SUBNET, HOST))
            .unwrap_or_else(|error| {
                let others = Network::list(&HostComputeQuery::default());
                panic!("{error:?}\nnetworks: {others:#?}")
            });
        let endpoint = network
            .add_endpoint(&HostComputeEndpoint::new(&name))
            .unwrap();
        let document = endpoint.document().unwrap();
        println!("{document:#?}");
        let address = document.ip_configurations[0].ip_address.clone();
        assert!(address.starts_with("198.18.77."), "{address}");
        let namespace = Namespace::create_from(&HostComputeNamespace::default()).unwrap();
        let endpoint = document.id.unwrap();
        namespace.add_endpoint(&endpoint).unwrap();
        Self {
            network: network.id().unwrap(),
            endpoint,
            address,
            namespace: namespace.id().unwrap(),
            _rule: FirewallRule::new(&name),
        }
    }

    /// The container has the endpoint's address and reaches the host.
    pub fn check(&self, container: &Container) {
        let output = container.command("ipconfig").output().unwrap();
        println!("{}", text(&output.stdout));
        assert!(text(&output.stdout).contains(&self.address));

        let listener = TcpListener::bind((HOST, 0)).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let len = stream.read(&mut request).unwrap();
            println!("{}", text(&request[..len]));
            let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
            stream.write_all(reply).unwrap();
        });
        let output = container
            .command("curl")
            .args(["--silent", "--show-error", "--max-time", "20", &url])
            .output()
            .unwrap();
        println!("{output:?}");
        assert_eq!(text(&output.stdout), "hello");
        server.join().unwrap();
    }

    pub fn delete(self) {
        Namespace::delete(&self.namespace).unwrap();
        Endpoint::delete(&self.endpoint).unwrap();
        Network::delete(&self.network).unwrap();
    }
}

/// Lets the containers in a subnet connect to this computer, whose firewall
/// drops that otherwise. The rule is removed on drop.
struct FirewallRule(String);

impl FirewallRule {
    fn new(name: &str) -> Self {
        let rule = format!("name={name}");
        netsh(&["show", "allprofiles", "state"]);
        netsh(&[
            "firewall",
            "add",
            "rule",
            &rule,
            "dir=in",
            "action=allow",
            "protocol=TCP",
            &format!("remoteip={SUBNET}"),
        ]);
        Self(rule)
    }
}

impl Drop for FirewallRule {
    fn drop(&mut self) {
        netsh(&["firewall", "delete", "rule", &self.0]);
    }
}

fn netsh(args: &[&str]) {
    let output = std::process::Command::new("netsh")
        .arg("advfirewall")
        .args(args)
        .output()
        .unwrap();
    println!("netsh {args:?}: {}", text(&output.stdout));
}
