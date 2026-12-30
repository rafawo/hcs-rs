// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! HCN calls against the host's network service. Creating a private network
//! needs administrator rights, which GitHub's Windows runners have.

#![cfg(windows)]

use std::sync::mpsc;
use std::time::Duration;

use hcs_rs::computenetwork::{self, Endpoint, LoadBalancer, Namespace, Network, NotificationKind};
use winerror_rs::codes;
use winutils_rs::guid::Guid;

#[test]
fn enumerate_everything() {
    println!("networks: {}", Network::enumerate(None).unwrap());
    println!("endpoints: {}", Endpoint::enumerate(None).unwrap());
    println!("namespaces: {}", Namespace::enumerate(None).unwrap());
    println!("load balancers: {}", LoadBalancer::enumerate(None).unwrap());
}

#[test]
fn open_missing_network() {
    let error = Network::open(&Guid::new().unwrap()).unwrap_err();
    println!("{error:?}");
    assert_eq!(error.code(), codes::HCN_E_NETWORK_NOT_FOUND);
}

#[test]
fn port_reservations() {
    for entry in computenetwork::guest_network_port_reservations().unwrap() {
        println!("{entry:?}");
    }
}

#[test]
fn private_network_with_an_endpoint() {
    let (sender, receiver) = mpsc::channel();
    let _callback = computenetwork::register_service_callback(move |notification| {
        let _ = sender.send((notification.kind(), notification.data().map(str::to_owned)));
    })
    .unwrap();

    let network_id = Guid::new().unwrap();
    let network = Network::create(
        &network_id,
        r#"{"SchemaVersion":{"Major":2,"Minor":0},"Name":"hcs-rs-test","Type":"Private"}"#,
    )
    .unwrap();
    let properties = network.properties(None).unwrap();
    println!("{properties}");
    assert!(
        properties.to_lowercase().contains(&network_id.to_string()),
        "{properties}"
    );

    let endpoint_id = Guid::new().unwrap();
    let endpoint = network
        .create_endpoint(
            &endpoint_id,
            &format!(
                r#"{{"SchemaVersion":{{"Major":2,"Minor":0}},"Name":"hcs-rs-test-endpoint","HostComputeNetwork":"{network_id}"}}"#
            ),
        )
        .unwrap();
    println!("{}", endpoint.properties(None).unwrap());
    drop(endpoint);
    Endpoint::delete(&endpoint_id).unwrap();

    drop(network);
    Network::delete(&network_id).unwrap();
    assert_eq!(
        Network::open(&network_id).unwrap_err().code(),
        codes::HCN_E_NETWORK_NOT_FOUND
    );

    // HCN reported the network's creation to the service callback.
    let mut kinds = Vec::new();
    while let Ok((kind, data)) = receiver.recv_timeout(Duration::from_secs(10)) {
        println!("{kind:?}: {data:?}");
        kinds.push(kind);
        if kind == NotificationKind::NetworkDelete {
            break;
        }
    }
    assert!(
        kinds.contains(&NotificationKind::NetworkCreate),
        "{kinds:?}"
    );
}
