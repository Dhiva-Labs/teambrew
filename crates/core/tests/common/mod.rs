#![allow(dead_code)]
//! Shared helpers for the core's integration tests.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewline_core::db::Store;
use crewline_core::ops::{DataLock, upgrade};
use crewline_core::service::setup::{SetupInput, setup};
use crewline_core::service::{Actor, Service, Via};

pub struct Ws {
    pub dir: tempfile::TempDir,
    pub lock: DataLock,
    pub svc: Service,
    pub owner: Actor,
}

impl Ws {
    pub fn path(&self) -> PathBuf {
        self.dir.path().join("crewline.db")
    }
}

/// A fresh desktop workspace, set up, with its owner as the actor.
pub fn workspace() -> Ws {
    let dir = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(dir.path()).unwrap();
    let lock = DataLock::try_acquire(dir.path()).unwrap();
    let store = match upgrade::open_desktop(&lock).unwrap() {
        upgrade::Opened::Ready { store, .. } => store,
        _ => panic!("new file should open"),
    };
    let svc = Service::new(Arc::new(store));
    let system = Actor { user_id: None, via: Via::App, agent: None };
    let res = svc
        .command(&system, None, |w| {
            setup(
                w,
                &SetupInput {
                    your_name: "Asha Rao".into(),
                    workspace_name: "Northwind Studio".into(),
                    timezone: Some("Europe/London".into()),
                },
            )
        })
        .unwrap();
    let owner = Actor { user_id: Some(res.owner_id), via: Via::App, agent: None };
    Ws { dir, lock, svc, owner }
}

/// Opens an existing, migrated file without the lock (for child processes).
pub fn open_store(path: &Path) -> Store {
    Store::open(path).unwrap()
}

/// CLOCK_MONOTONIC in nanoseconds: one clock for every process on the machine.
pub fn mono_ns() -> u128 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u128 * 1_000_000_000 + ts.tv_nsec as u128
}
