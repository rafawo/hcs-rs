// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Nano Server, unpacked.

use std::sync::OnceLock;

use hcs_rs::layers::{LayerStore, StoredLayer};

use crate::common::{nanoserver, temp_dir};

/// Imports Nano Server into `store`. Returns its top layer.
pub fn import(store: &LayerStore) -> StoredLayer {
    let mut top = None;
    for layer in nanoserver().layers() {
        let diff_id = layer.diff_id().to_string();
        let imported = store.import(&diff_id, top.as_ref(), layer.open().unwrap());
        top = Some(imported.unwrap());
    }
    top.expect("Nano Server has layers")
}

/// Nano Server, imported once for all tests that share it.
pub fn image() -> &'static (LayerStore, StoredLayer) {
    static IMAGE: OnceLock<(LayerStore, StoredLayer)> = OnceLock::new();
    IMAGE.get_or_init(|| {
        let store = LayerStore::open(&temp_dir("nanoserver").join("layers")).unwrap();
        let top = import(&store);
        (store, top)
    })
}
