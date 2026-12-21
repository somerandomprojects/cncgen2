//! On-disk cache: hits, misses, invalidation and corruption handling.

use std::cell::Cell;
use std::path::Path;

use rts_proto::cache::{Cache, cached};

fn data_dir(root: &Path) -> std::path::PathBuf {
    let data = root.join("Data");
    std::fs::create_dir_all(data.join("Win32/levels")).unwrap();
    std::fs::write(data.join("cas.cat"), b"catalog").unwrap();
    std::fs::write(data.join("Win32/levels/a.toc"), b"toc").unwrap();
    std::fs::write(data.join("Win32/levels/a.sb"), b"sb").unwrap();
    data
}

/// Builds `value`, counting the builds.
fn build<'a>(count: &'a Cell<u32>, value: &'a str) -> impl FnOnce() -> anyhow::Result<String> + 'a {
    move || {
        count.set(count.get() + 1);
        Ok(value.to_owned())
    }
}

#[test]
fn second_lookup_is_served_from_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let data = data_dir(tmp.path());
    let root = tmp.path().join("cache");
    let builds = Cell::new(0);
    let cache = Cache::open_in(&root, &data).unwrap();
    assert_eq!(cache.get_or_build("level/levels/mp/x", build(&builds, "first")).unwrap(), "first");
    // A fresh handle (as in a new process) sees the stored value.
    let cache = Cache::open_in(&root, &data).unwrap();
    assert_eq!(cache.get_or_build("level/levels/mp/x", build(&builds, "second")).unwrap(), "first");
    assert_eq!(builds.get(), 1);
    // Keys are independent.
    assert_eq!(cache.get_or_build("level/levels/mp/y", build(&builds, "other")).unwrap(), "other");
    assert_eq!(builds.get(), 2);
}

#[test]
fn changed_game_data_invalidates() {
    let tmp = tempfile::tempdir().unwrap();
    let data = data_dir(tmp.path());
    let root = tmp.path().join("cache");
    let builds = Cell::new(0);
    Cache::open_in(&root, &data).unwrap().get_or_build("k", build(&builds, "old")).unwrap();
    std::fs::write(data.join("Win32/levels/a.sb"), b"patched superbundle").unwrap();
    let value = Cache::open_in(&root, &data).unwrap().get_or_build("k", build(&builds, "new")).unwrap();
    assert_eq!((value.as_str(), builds.get()), ("new", 2));
}

#[test]
fn corrupt_or_mistyped_entries_are_rebuilt() {
    let tmp = tempfile::tempdir().unwrap();
    let data = data_dir(tmp.path());
    let root = tmp.path().join("cache");
    let cache = Cache::open_in(&root, &data).unwrap();
    let builds = Cell::new(0);
    cache.get_or_build("k", build(&builds, "a value long enough to matter")).unwrap();
    // Read back as another type: the bytes don't decode to exactly a u8, so it is rebuilt.
    assert_eq!(cache.get_or_build("k", || Ok(7u8)).unwrap(), 7);
    // Overwrite every entry with garbage.
    for dir in std::fs::read_dir(&root).unwrap() {
        for entry in std::fs::read_dir(dir.unwrap().path()).unwrap() {
            std::fs::write(entry.unwrap().path(), [0xFF; 3]).unwrap();
        }
    }
    assert_eq!(cache.get_or_build("k", build(&builds, "rebuilt")).unwrap(), "rebuilt");
}

#[test]
fn build_errors_propagate_and_store_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = data_dir(tmp.path());
    let cache = Cache::open_in(&tmp.path().join("cache"), &data).unwrap();
    assert!(cache.get_or_build::<String>("k", || anyhow::bail!("boom")).is_err());
    let builds = Cell::new(0);
    assert_eq!(cache.get_or_build("k", build(&builds, "ok")).unwrap(), "ok");
    assert_eq!(builds.get(), 1);
}

#[test]
fn missing_game_data_means_no_cache() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(Cache::open_in(&tmp.path().join("cache"), &tmp.path().join("nowhere")).is_none());
    let builds = Cell::new(0);
    assert_eq!(cached(None, "k", build(&builds, "direct")).unwrap(), "direct");
    assert_eq!(builds.get(), 1);
}
