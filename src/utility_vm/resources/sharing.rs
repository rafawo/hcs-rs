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

use winerror_rs::Result;

use super::Undo;
use crate::Guid;
use crate::error::invalid;
use crate::json::host_path;
use crate::sync::{Promise, lock};

/// What can be shared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    /// A network namespace and its adapters.
    Namespace(Guid),
    /// A disk, layer or folder, by its path on the host.
    Host(String),
    /// A named pipe of the host, by its path in lower case.
    Pipe(String),
    /// The changes of a container on the disk with this path, which only one
    /// container at a time can have there.
    Scratch(String),
}

impl Key {
    pub(super) fn host(path: &Path) -> Self {
        Self::Host(normalize(path))
    }

    pub(super) fn scratch(path: &Path) -> Self {
        Self::Scratch(normalize(path))
    }
}

/// The same text for all ways to write `path`, also through links. Windows
/// ignores the case.
pub(super) fn normalize(path: &Path) -> String {
    let real = std::fs::canonicalize(path);
    let path = host_path(real.as_deref().unwrap_or(path)).to_lowercase();
    path.trim_start_matches(r"\\?\").to_owned()
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Namespace(id) => write!(f, "the namespace {id}"),
            Self::Host(path) | Self::Pipe(path) => f.write_str(path),
            Self::Scratch(path) => write!(f, "a container's file system on {path}"),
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
    /// Removes it, last step first.
    undo: Vec<Undo>,
    /// How many steps remove all of it.
    steps: usize,
    /// Where a disk or folder is in the guest, or a namespace's ID there.
    path: Option<String>,
}

impl Shared {
    /// Counts one more user, unless a part of it is missing.
    fn start_using(&mut self, key: &Key) -> Result<()> {
        if self.undo.len() != self.steps {
            let detail = format!("the VM still has a part of {key} that couldn't be removed");
            return Err(invalid(detail));
        }
        self.users += 1;
        Ok(())
    }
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
    pub(super) async fn start_using(&self, key: &Key, by_caller: bool) -> Result<bool> {
        self.when_settled(key, |all| {
            if let Some(shared) = all.get_mut(key) {
                return shared.start_using(key).map(|()| false);
            }
            let shared = Shared {
                users: 1,
                by_caller,
                settled: Promise::new(),
                undo: Vec::new(),
                steps: 0,
                path: None,
            };
            all.insert(key.clone(), shared);
            Ok(true)
        })
        .await
    }

    /// Counts a user of `key` if the caller attached it, and returns whether
    /// they did.
    pub(super) async fn start_using_attached(&self, key: &Key) -> Result<bool> {
        self.when_settled(key, |all| match all.get_mut(key) {
            Some(shared) if shared.by_caller => shared.start_using(key).map(|()| true),
            _ => Ok(false),
        })
        .await
    }

    /// Changes `key` with `change`. Nobody is adding or removing it any more.
    fn settle(&self, key: &Key, change: impl FnOnce(&mut Shared)) {
        let settled = lock(&self.0).get_mut(key).map(|shared| {
            change(shared);
            shared.settled.clone()
        });
        // Only now that the lock is released: what this wakes may use it.
        if let Some(settled) = settled {
            settled.set(());
        }
    }

    /// `key` is in the VM now, with this path in the guest. `undo` removes it.
    pub(super) fn added(&self, key: &Key, path: Option<String>, undo: Vec<Undo>) {
        self.settle(key, |shared| {
            shared.steps = undo.len();
            shared.undo = undo;
            shared.path = path;
        });
    }

    /// The only user of `key` couldn't remove it, and still uses it. `undo`
    /// removes what is left.
    pub(super) fn kept(&self, key: &Key, undo: Vec<Undo>) {
        self.settle(key, |shared| {
            shared.users = 1;
            shared.undo = undo;
        });
    }

    /// Nobody knows which part of `key` is in the VM, so nobody can use it any
    /// more.
    pub(super) fn lost(&self, key: &Key) {
        self.settle(key, |shared| shared.steps = usize::MAX);
    }

    /// The path in the guest of what `key` is.
    pub(super) fn path(&self, key: &Key) -> Option<String> {
        lock(&self.0).get(key)?.path.clone()
    }

    /// Takes the path from the others, for what only one of them can use.
    pub(super) fn take_path(&self, key: &Key) -> Option<String> {
        lock(&self.0).get_mut(key)?.path.take()
    }

    /// Lets others take the path again.
    pub(super) fn give_path(&self, key: &Key, path: String) {
        if let Some(shared) = lock(&self.0).get_mut(key) {
            shared.path = Some(path);
        }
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

    fn steps(count: u8) -> Vec<Undo> {
        (0..count).map(Undo::Pmem).collect()
    }

    #[test]
    fn a_second_user_waits_for_the_first() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, false)).unwrap());
        let mut second = pin!(sharing.start_using(&key, false));
        assert!(poll(second.as_mut()).is_pending());
        sharing.added(&key, Some("/layer".to_owned()), steps(1));
        assert!(!now(second).unwrap());
        assert_eq!(sharing.path(&key).unwrap(), "/layer");

        // The last one takes it away, and someone else adds it again.
        assert!(sharing.stop_using(&key).is_none());
        assert_eq!(sharing.stop_using(&key).unwrap().len(), 1);
        let mut third = pin!(sharing.start_using(&key, false));
        assert!(poll(third.as_mut()).is_pending());
        sharing.removed(&key);
        assert!(now(third).unwrap());
        assert!(sharing.path(&key).is_none());
    }

    #[test]
    fn a_second_user_takes_over_when_the_first_fails() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, false)).unwrap());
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
        assert!(now(second.as_mut()).unwrap());
        assert!(poll(third.as_mut()).is_pending());
        sharing.added(&key, None, Vec::new());
        assert!(!now(third.as_mut()).unwrap());
    }

    #[test]
    fn what_cant_be_removed_can_still_be_used() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, false)).unwrap());
        sharing.added(&key, None, steps(2));
        let undo = sharing.stop_using(&key).unwrap();
        let mut second = pin!(sharing.start_using(&key, false));
        assert!(poll(second.as_mut()).is_pending());
        sharing.kept(&key, undo);
        assert!(!now(second).unwrap());
        // Both use it now, so it takes both to remove it.
        assert!(sharing.stop_using(&key).is_none());
        assert_eq!(sharing.stop_using(&key).unwrap().len(), 2);
    }

    #[test]
    fn nobody_uses_what_is_half_removed() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, true)).unwrap());
        sharing.added(&key, None, steps(2));
        assert_eq!(sharing.stop_using(&key).unwrap().len(), 2);
        sharing.kept(&key, steps(1));
        let error = now(sharing.start_using(&key, false)).unwrap_err();
        assert!(
            error.detail().unwrap().contains("a part of layer"),
            "{error:?}"
        );
        assert!(now(sharing.start_using_attached(&key)).is_err());
        // The one who tried it can try again.
        assert_eq!(sharing.stop_using(&key).unwrap().len(), 1);
        sharing.removed(&key);
        assert!(now(sharing.start_using(&key, false)).unwrap());

        // Nor what was only half added, and couldn't be taken back.
        sharing.kept(&key, steps(1));
        assert!(now(sharing.start_using(&key, false)).is_err());
    }

    #[test]
    fn nobody_waits_for_what_is_lost() {
        let (sharing, key) = (Sharing::default(), Key::Host("layer".to_owned()));
        assert!(now(sharing.start_using(&key, false)).unwrap());
        let mut second = pin!(sharing.start_using(&key, false));
        assert!(poll(second.as_mut()).is_pending());
        sharing.lost(&key);
        assert!(now(second).is_err());
        assert!(now(sharing.start_using(&key, true)).is_err());
    }

    #[test]
    fn only_what_the_caller_attached_is_attached() {
        let (sharing, key) = (Sharing::default(), Key::Host("disk".to_owned()));
        assert!(!now(sharing.start_using_attached(&key)).unwrap());
        assert!(now(sharing.start_using(&key, false)).unwrap());
        sharing.added(&key, None, Vec::new());
        assert!(!now(sharing.start_using_attached(&key)).unwrap());
        assert!(sharing.stop_using(&key).is_some());
        sharing.removed(&key);

        assert!(now(sharing.start_using(&key, true)).unwrap());
        let mut container = pin!(sharing.start_using_attached(&key));
        assert!(poll(container.as_mut()).is_pending());
        sharing.added(&key, None, Vec::new());
        assert!(now(container).unwrap());
        assert!(sharing.stop_using(&key).is_none());
    }

    #[test]
    fn a_path_can_be_written_in_several_ways() {
        let key = |path: &str| Key::host(Path::new(path));
        assert_eq!(key(r"C:\Layers\one.vhd"), key("c:/layers/./ONE.vhd"));
        let here = std::env::current_dir().unwrap();
        assert_eq!(key("one.vhd"), Key::host(&here.join("one.vhd")));
        assert_ne!(key(r"C:\one.vhd"), key(r"D:\one.vhd"));
        // A file that exists, in the form that has no links.
        let real = std::fs::canonicalize("Cargo.toml").unwrap();
        assert_eq!(key("Cargo.toml"), Key::host(&real));
    }
}
