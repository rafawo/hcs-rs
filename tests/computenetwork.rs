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

mod common;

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
    // These have no code of their own.
    let id = Guid::new().unwrap();
    let not_found = codes::ERROR_NOT_FOUND;
    assert_eq!(Namespace::open(&id).unwrap_err().code(), not_found);
    assert_eq!(LoadBalancer::open(&id).unwrap_err().code(), not_found);
}

#[test]
fn port_reservations() {
    let reservations = computenetwork::guest_network_port_reservations();
    if common::windows_build() < 26100 {
        let error = reservations.unwrap_err();
        assert_eq!(error.code(), codes::ERROR_PROC_NOT_FOUND);
        return;
    }
    for entry in reservations.unwrap() {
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

    {
        // SAFETY: `network` keeps the handle open for the view's life.
        let view = unsafe { Network::borrow_raw(network.as_raw()) };
        assert_eq!(view.id().unwrap(), network_id);
    }
    // Neither the view nor giving up the handle closed it.
    // SAFETY: nothing else owns the handle.
    let network = unsafe { Network::from_raw(network.into_raw()) };
    assert_eq!(network.id().unwrap(), network_id);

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

#[test]
#[cfg(feature = "schema")]
fn typed_documents() {
    use hcs_rs::netschema::{
        AclPolicy, Direction, EndpointPolicy, HostComputeEndpoint, HostComputeNamespace,
        HostComputeNetwork, HostComputeQuery, NetworkType, RequestType,
    };

    // Whatever is on this host can be read.
    println!("{:#?}", Network::list(&HostComputeQuery::all()).unwrap());
    println!("{:#?}", Endpoint::list(&HostComputeQuery::all()).unwrap());
    println!("{:#?}", Namespace::list(&HostComputeQuery::all()).unwrap());
    LoadBalancer::list(&HostComputeQuery::all()).unwrap();

    let name = format!("hcs-rs-typed-{}", std::process::id());
    assert!(Network::find(&name).unwrap().is_none());
    let network = Network::create_from(&HostComputeNetwork {
        name: name.clone(),
        network_type: NetworkType::Private,
        ..HostComputeNetwork::default()
    })
    .unwrap();
    let network_id = network.id().unwrap();
    let found = Network::find(&name).unwrap().unwrap();
    assert_eq!(found.id, Some(network_id));
    assert_eq!(found.network_type, NetworkType::Private);

    let endpoint = network
        .add_endpoint(&HostComputeEndpoint::new(&format!("{name}-endpoint")))
        .unwrap();
    let endpoint_id = endpoint.id().unwrap();
    let listed = Endpoint::list(&HostComputeQuery::on_network(&network_id)).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, Some(endpoint_id));
    assert_eq!(listed[0].host_compute_network, Some(network_id));

    let acl = EndpointPolicy::Acl(AclPolicy {
        direction: Direction::Out,
        remote_addresses: "10.1.2.3".to_owned(),
        priority: 300,
        ..AclPolicy::default()
    });
    endpoint.change_policies(RequestType::Add, &[acl]).unwrap();
    let policies = endpoint.document().unwrap().policies;
    println!("{policies:#?}");
    assert!(policies.iter().any(|policy| matches!(
        policy,
        EndpointPolicy::Acl(acl) if acl.remote_addresses.contains("10.1.2.3")
    )));

    let namespace = Namespace::create_from(&HostComputeNamespace::default()).unwrap();
    namespace.add_endpoint(&endpoint_id).unwrap();
    println!("{}", namespace.properties(None).unwrap());
    assert_eq!(namespace.document().unwrap().endpoint_ids(), [endpoint_id]);
    namespace.remove_endpoint(&endpoint_id).unwrap();
    assert!(namespace.document().unwrap().endpoint_ids().is_empty());

    Namespace::delete(&namespace.id().unwrap()).unwrap();
    Endpoint::delete(&endpoint_id).unwrap();
    Network::delete(&network_id).unwrap();
}
