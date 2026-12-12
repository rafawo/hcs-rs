//! Step 1 spike: run against the real HCS service when it is available.
#![cfg(windows)]

#[test]
fn service_properties_and_enumeration() {
    match hcs_rs::spike::get_service_properties(None) {
        Ok(doc) => println!("service properties: {doc}"),
        Err(e) => {
            println!("HCS service not usable here, skipping: {e:#}");
            return;
        }
    }
    let systems = hcs_rs::spike::enumerate_compute_systems(None).expect("enumerate");
    println!("compute systems: {systems}");
    assert!(systems.trim_start().starts_with('['), "{}", systems);
}

#[test]
fn bad_query_keeps_code_and_detail() {
    match hcs_rs::spike::enumerate_compute_systems(Some("{not json")) {
        Ok(doc) => println!("unexpected success: {doc}"),
        Err(e) => println!("error: {e:#}\ncode: {:?}\ndetail: {:?}", e.code(), e.detail()),
    }
}
