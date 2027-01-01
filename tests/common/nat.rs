// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! A NAT network with a container on it, which talks to the host.

#![allow(dead_code, reason = "not every test file uses all of it")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Mutex, MutexGuard, PoisonError};

use hcs_rs::computenetwork::{Endpoint, Namespace, Network};
use hcs_rs::container::Container;
use hcs_rs::netschema::{
    AclPolicy, Action, Direction, EndpointPolicy, HostComputeEndpoint, HostComputeNamespace,
    HostComputeNetwork, HostComputeQuery, RequestType,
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
    pub network: Guid,
    pub endpoint: Guid,
    pub address: String,
    pub namespace: Guid,
    _rule: FirewallRule,
    _only: MutexGuard<'static, ()>,
}

/// Tests that run at the same time can't use the same subnet.
static ONLY: Mutex<()> = Mutex::new(());

impl Nat {
    pub fn new() -> Self {
        Self::with(|_, _| ())
    }

    /// `change` can change the documents of the network and the endpoint.
    pub fn with(change: impl FnOnce(&mut HostComputeNetwork, &mut HostComputeEndpoint)) -> Self {
        let only = ONLY.lock().unwrap_or_else(PoisonError::into_inner);
        let name = format!("hcs-rs-nat-{}", std::process::id());
        let mut network = HostComputeNetwork::nat(&name, SUBNET, HOST);
        let mut endpoint = HostComputeEndpoint::new(&name);
        change(&mut network, &mut endpoint);
        let network = Network::create_from(&network).unwrap_or_else(|error| {
            let others = Network::list(&HostComputeQuery::default());
            panic!("{error:?}\nnetworks: {others:#?}")
        });
        let endpoint = network.add_endpoint(&endpoint).unwrap_or_else(|error| {
            // So that the next test can use the subnet.
            let _ = Network::delete(network.id().unwrap());
            panic!("{error:?}")
        });
        let document = endpoint.document().unwrap();
        println!("{document:#?}");
        let address = document.ip_configurations[0].ip_address.clone();
        assert!(address.starts_with("198.18.77."), "{address}");
        let namespace = Namespace::create_from(&HostComputeNamespace::default()).unwrap();
        let endpoint = document.id.unwrap();
        namespace.add_endpoint(endpoint).unwrap();
        Self {
            network: network.id().unwrap(),
            endpoint,
            address,
            namespace: namespace.id().unwrap(),
            _rule: FirewallRule::new(&name),
            _only: only,
        }
    }

    /// The container has the endpoint's address and reaches the host.
    pub fn check(&self, container: &Container) {
        self.check_with(|url| {
            let run = |program: &str, args: &[&str]| {
                let output = container.command(program).args(args).output().unwrap();
                println!("{output:?}");
                text(&output.stdout)
            };
            let addresses = run("ipconfig", &[]);
            let options = ["--silent", "--show-error", "--max-time", "20", url];
            format!("{addresses}\n{}", run("curl", &options))
        });
    }

    /// `fetch` returns the container's addresses and what is at a URL.
    pub fn check_with(&self, fetch: impl FnOnce(&str) -> String) {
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
        let output = fetch(&url);
        println!("{output}");
        assert!(output.contains(&self.address));
        assert!(output.ends_with("hello"));
        server.join().unwrap();
    }

    /// Blocks one port of the host with a rule for the endpoint. The
    /// container still reaches another port, and both once the rule is gone.
    /// Windows has no such rules for VMs on NAT networks.
    pub fn check_rules(&self, container: &Container) {
        let [open, blocked] = [(); 2].map(|()| serve());
        assert!(fetches(container, open) && fetches(container, blocked));
        let endpoint = Endpoint::open(self.endpoint).unwrap();
        let rule = EndpointPolicy::Acl(AclPolicy {
            protocols: "6".to_owned(),
            action: Action::Block,
            direction: Direction::Out,
            remote_addresses: HOST.to_owned(),
            remote_ports: blocked.to_string(),
            priority: 200,
            ..AclPolicy::default()
        });
        // With any rule, what no rule allows is blocked.
        let allow = |direction| {
            EndpointPolicy::Acl(AclPolicy {
                direction,
                priority: 1000,
                ..AclPolicy::default()
            })
        };
        let rules = [rule, allow(Direction::Out), allow(Direction::In)];
        endpoint.change_policies(RequestType::Add, &rules).unwrap();
        assert_eq!(endpoint.document().unwrap().policies, rules);
        let reached = [open, blocked].map(|port| fetches(container, port));
        assert_eq!(reached, [true, false]);
        endpoint
            .change_policies(RequestType::Remove, &rules)
            .unwrap();
        assert!(fetches(container, blocked));
    }

    /// The container, which has no network, doesn't reach the host.
    pub fn check_unreachable(&self, container: &Container) {
        assert!(!fetches(container, serve()));
    }

    pub fn delete(self) {
        Namespace::delete(self.namespace).unwrap();
        Endpoint::delete(self.endpoint).unwrap();
        Network::delete(self.network).unwrap();
    }
}

impl Drop for Nat {
    /// After a failure, so that the next test can use the subnet.
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = Namespace::delete(self.namespace);
            let _ = Endpoint::delete(self.endpoint);
            let _ = Network::delete(self.network);
        }
    }
}

/// Answers on a port of the host until the tests end.
fn serve() -> u16 {
    let listener = TcpListener::bind((HOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            // A client that is gone doesn't matter.
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nhello");
        }
    });
    port
}

fn fetches(container: &Container, port: u16) -> bool {
    let url = format!("http://{HOST}:{port}/");
    let options = ["--silent", "--show-error", "--max-time", "10", &url];
    let output = container.command("curl").args(options).output().unwrap();
    println!("{url}: {output:?}");
    text(&output.stdout) == "hello"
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
