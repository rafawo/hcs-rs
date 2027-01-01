// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What several containers in a VM use at once. The first one adds it, and
//! the last one removes it, while others that want it wait.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Mutex;

use super::Undo;
use crate::Guid;
use crate::json::host_path;
use crate::sync::{Promise, lock};

/// What can be shared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    /// A network namespace and its adapters.
    Namespace(Guid),
    /// A disk, layer or folder, by its path on the host.
    Host(String),
}

impl Key {
    /// All ways to write a path are the same key. Windows ignores the case.
    pub(super) fn host(path: &Path) -> Self {
        Self::Host(host_path(path).to_lowercase())
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Namespace(id) => write!(f, "the namespace {id}"),
            Self::Host(path) => f.write_str(path),
        }
    }
}

#[derive(Debug)]
struct Shared {
    /// How many containers use it, and the caller if they attached it.
    users: u32,
    /// Whether the caller attached it.
    by_caller: bool,
    /// Is set unless its first user is adding it, or its last one removing it.
    settled: Promise<()>,
    /// Removes it, last first.
    undo: Vec<Undo>,
    /// Where a disk or folder is in the guest, or a namespace's ID there.
    path: Option<String>,
}

/// What the containers in a VM share.
#[derive(Debug, Default)]
pub(in crate::utility_vm) struct Sharing(Mutex<HashMap<Key, Shared>>);

impl Sharing {
    /// Calls `then` when nobody is adding or removing `key`.
    async fn when_settled<T>(
        &self,
        key: &Key,
        then: impl FnOnce(&mut HashMap<Key, Shared>) -> T,
    ) -> T {
        loop {
            let settled = {
                let mut all = lock(&self.0);
                match all.get(key) {
                    Some(shared) if !shared.settled.is_set() => shared.settled.wait(),
                    _ => return then(&mut all),
                }
            };
            settled.await;
        }
    }

    /// Counts a user of `key`. Returns whether it is the first one, who has
    /// to add it to the VM and call [`added`](Self::added).
    pub(super) async fn start_using(&self, key: &Key, by_caller: bool) -> bool {
        self.when_settled(key, |all| {
            if let Some(shared) = all.get_mut(key) {
                shared.users += 1;
                return false;
            }
            let shared = Shared {
                users: 1,
                by_caller,
                settled: Promise::new(),
                undo: Vec::new(),
                path: None,
            };
            all.insert(key.clone(), shared);
            true
        })
        .await
    }

    /// Counts a user of `key` if the caller attached it, and returns whether
    /// they did.
    pub(super) async fn start_using_attached(&self, key: &Key) -> bool {
        self.when_settled(key, |all| match all.get_mut(key) {
            Some(shared) if shared.by_caller => {
                shared.users += 1;
                true
            }
            _ => false,
        })
        .await
    }

    /// `key` is in the VM now, with this path in the guest. `undo` removes it.
    pub(super) fn added(&self, key: &Key, path: Option<String>, undo: Vec<Undo>) {
        let settled = lock(&self.0).get_mut(key).map(|shared| {
            shared.undo = undo;
            shared.path = path;
            shared.settled.clone()
        });
        // Only now that the lock is released: what this wakes may use it.
        if let Some(settled) = settled {
            settled.set(());
        }
    }

    /// The path in the guest of what `key` is.
    pub(super) fn path(&self, key: &Key) -> Option<String> {
        lock(&self.0).get(key)?.path.clone()
    }

    /// Takes the path from the others, for what only one of them can use.
    pub(super) fn take_path(&self, key: &Key) -> Option<String> {
        lock(&self.0).get_mut(key)?.path.take()
    }

    /// Counts a user of `key` less. The last one gets what removes it from
    /// the VM, and has to call [`removed`](Self::removed) after that.
    pub(super) fn stop_using(&self, key: &Key) -> Option<Vec<Undo>> {
        let mut all = lock(&self.0);
        let shared = all.get_mut(key)?;
        shared.users -= 1;
        if shared.users > 0 {
            return None;
        }
        if shared.settled.is_set() {
            shared.settled = Promise::new();
        }
        Some(std::mem::take(&mut shared.undo))
    }

    /// `key` is no longer in the VM, so anyone can add it again.
    pub(super) fn removed(&self, key: &Key) {
        let shared = lock(&self.0).remove(key);
        if let Some(shared) = shared {
            shared.settled.set(());
        }
    }
}

#[cfg(test)]
mod tests {
    use core::future::Future;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    use super::*;

    fn poll<F: Future>(future: core::pin::Pin<&mut F>) -> Poll<F::Output> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    fn now<T>(future: impl Future<Output = T>) -> T {
        match poll(pin!(future)) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("it waits"),
        }
    }

    #[test]
    fn a_second_user_waits_for_the_first() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, false)));
        let mut second = pin!(sharing.start_using(&key, false));
        assert!(poll(second.as_mut()).is_pending());
        let undo = Undo::ShareName("s0".to_owned());
        sharing.added(&key, Some("/layer".to_owned()), vec![undo]);
        assert_eq!(poll(second), Poll::Ready(false));
        assert_eq!(sharing.path(&key).unwrap(), "/layer");

        // The last one takes it away, and someone else adds it again.
        assert!(sharing.stop_using(&key).is_none());
        assert_eq!(sharing.stop_using(&key).unwrap().len(), 1);
        let mut third = pin!(sharing.start_using(&key, false));
        assert!(poll(third.as_mut()).is_pending());
        sharing.removed(&key);
        assert_eq!(poll(third), Poll::Ready(true));
        assert!(sharing.path(&key).is_none());
    }

    #[test]
    fn a_second_user_takes_over_when_the_first_fails() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, false)));
        let mut others = [
            Box::pin(sharing.start_using(&key, false)),
            Box::pin(sharing.start_using(&key, false)),
        ];
        for other in &mut others {
            assert!(poll(other.as_mut()).is_pending());
        }
        assert!(sharing.stop_using(&key).unwrap().is_empty());
        sharing.removed(&key);
        let [second, third] = &mut others;
        assert_eq!(poll(second.as_mut()), Poll::Ready(true));
        assert!(poll(third.as_mut()).is_pending());
        sharing.added(&key, None, Vec::new());
        assert_eq!(poll(third.as_mut()), Poll::Ready(false));
    }

    #[test]
    fn only_what_the_caller_attached_is_attached() {
        let (sharing, key) = (Sharing::default(), Key::Host("disk".to_owned()));
        assert!(!now(sharing.start_using_attached(&key)));
        assert!(now(sharing.start_using(&key, false)));
        sharing.added(&key, None, Vec::new());
        assert!(!now(sharing.start_using_attached(&key)));
        assert!(sharing.stop_using(&key).is_some());
        sharing.removed(&key);

        assert!(now(sharing.start_using(&key, true)));
        let mut container = pin!(sharing.start_using_attached(&key));
        assert!(poll(container.as_mut()).is_pending());
        sharing.added(&key, None, Vec::new());
        assert_eq!(poll(container), Poll::Ready(true));
        assert!(sharing.stop_using(&key).is_none());
    }

    #[test]
    fn a_path_can_be_written_in_several_ways() {
        let key = |path: &str| Key::host(Path::new(path));
        assert_eq!(key(r"C:\Layers\one.vhd"), key("c:/layers/./ONE.vhd"));
        let here = std::env::current_dir().unwrap();
        assert_eq!(key("one.vhd"), Key::host(&here.join("one.vhd")));
        assert_ne!(key(r"C:\one.vhd"), key(r"D:\one.vhd"));
    }
}
