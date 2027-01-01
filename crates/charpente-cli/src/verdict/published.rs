//! Whether the registry crates an app builds are the ones their registry
//! published. cargo checks a crate's checksum when it downloads it and never
//! reads the unpacked copy again, which anyone on the machine can edit. cargo
//! builds the edit under an unchanged `Cargo.lock`, and keeps what it built
//! after the edit is gone.

use super::app::Published;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Refuses when a file of `crates` differs from the download that
/// `Cargo.lock`'s checksum names, which it unpacks under `scratch`. Answers
/// those cargo holds no download for: another source stands in for their
/// registry (a vendored directory, a local registry).
pub fn check<'a>(crates: &'a [Published], scratch: &Path) -> Result<Vec<&'a Published>, String> {
    let scratch = scratch.join("published");
    super::clear(&scratch)?;
    let next = AtomicUsize::new(0);
    let worker = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(c) = crates.get(i) else { return done };
            // A directory of its own: two registries can hold one name and version.
            let compared = download(c).map(|d| compare(c, &d, &scratch.join(i.to_string())));
            done.push((i, compared));
        }
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    #[allow(clippy::disallowed_methods)] // edge tooling: each crate by itself
    let mut done: Vec<(usize, Option<Result<(), String>>)> = std::thread::scope(|s| {
        let running: Vec<_> = (0..workers).map(|_| s.spawn(worker)).collect();
        let joined = running.into_iter().map(|w| w.join().expect("compares"));
        joined.flatten().collect()
    });
    // In the crates' order, so the refusal doesn't depend on who was first.
    done.sort_by_key(|(i, _)| *i);
    super::clear(&scratch)?;
    let mut stand_ins = Vec::new();
    for (i, compared) in done {
        match compared {
            Some(compared) => compared?,
            None => stand_ins.push(&crates[i]),
        }
    }
    Ok(stand_ins)
}

/// macOS's tar takes a file named `._x` for the metadata of `x` unless told.
const TAR: &[&str] = match cfg!(target_os = "macos") {
    true => &["/usr/bin/tar", "--no-mac-metadata", "--options", "!mac-ext"],
    false => &["tar"],
};

/// cargo unpacks registry/cache/REGISTRY/NAME-VERSION.crate to
/// registry/src/REGISTRY/NAME-VERSION.
fn download(c: &Published) -> Option<PathBuf> {
    let registry = c.dir.parent()?;
    let mut name = c.dir.file_name()?.to_os_string();
    name.push(".crate");
    let cache = registry.parent()?.parent()?.join("cache");
    let download = cache.join(registry.file_name()?).join(name);
    download.is_file().then_some(download)
}

fn compare(c: &Published, download: &Path, scratch: &Path) -> Result<(), String> {
    let fix = format!(
        "Fix: delete {} and {}, and cargo downloads the crate again. To judge the app with a changed {}, make it a member of the workspace.",
        c.dir.display(),
        download.display(),
        c.name
    );
    let refusal = |what: String| {
        format!(
            "charpente verdict: {} {} is not as its registry published it: {what}. cargo builds it all the same, and nothing in a record would show it. {fix}",
            c.name, c.version
        )
    };
    #[allow(clippy::disallowed_methods)] // edge tooling reads cargo's download
    let bytes = std::fs::read(download)
        .map_err(|e| refusal(format!("{} cannot be read ({e})", download.display())))?;
    if c.checksum.as_deref() != Some(&format!("{:x}", Sha256::digest(&bytes))) {
        return Err(refusal(format!(
            "{} doesn't have the checksum in Cargo.lock",
            download.display()
        )));
    }
    super::clear(scratch)?;
    let unpacked = super::spawn(TAR[0])
        .args(&TAR[1..])
        .arg("-xzf")
        .arg(download)
        .arg("-C")
        .arg(scratch)
        .output()
        .map_err(|e| {
            format!("charpente verdict: cannot run `tar` to unpack {}: {e}. Fix: install tar and put it on PATH.", download.display())
        })?;
    if !unpacked.status.success() {
        return Err(format!(
            "charpente verdict: `tar` cannot unpack {}: {}\nFix: repair what tar names and rerun.",
            download.display(),
            String::from_utf8_lossy(&unpacked.stderr).trim()
        ));
    }
    let published = files(&scratch.join(c.dir.file_name().unwrap_or_default()))?;
    let mut built = files(&c.dir)?;
    // cargo's own mark that it finished unpacking.
    built.remove(Path::new(".cargo-ok"));
    let all = published.keys().chain(built.keys());
    match all.into_iter().find(|f| published.get(*f) != built.get(*f)) {
        None => Ok(()),
        Some(f) => {
            let how = match (published.get(f), built.get(f)) {
                (None, _) => "is not in the download",
                (_, None) => "is missing",
                _ => "differs",
            };
            Err(refusal(format!("{} {how}", c.dir.join(f).display())))
        }
    }
}

/// Every file under `dir` by its path there, with its bytes. `None` stands for
/// what is no plain file.
#[allow(clippy::disallowed_methods)] // edge tooling reads the copy cargo builds
fn files(dir: &Path) -> Result<BTreeMap<PathBuf, Option<Vec<u8>>>, String> {
    let fail = |p: &Path, e: std::io::Error| {
        format!(
            "charpente verdict: cannot read {} to compare it with what its registry published: {e}. Fix: make it readable, or delete the crate's directory and cargo unpacks it again.",
            p.display()
        )
    };
    let mut out = BTreeMap::new();
    let mut work = vec![dir.to_path_buf()];
    while let Some(at) = work.pop() {
        for entry in std::fs::read_dir(&at).map_err(|e| fail(&at, e))? {
            let entry = entry.map_err(|e| fail(&at, e))?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| fail(&path, e))?;
            if kind.is_dir() {
                work.push(path);
                continue;
            }
            let bytes = match kind.is_file() {
                true => Some(std::fs::read(&path).map_err(|e| fail(&path, e))?),
                false => None,
            };
            let name = path.strip_prefix(dir).expect("under dir").to_path_buf();
            out.insert(name, bytes);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use std::process::Command;

    /// cargo's layout for one crate, as `cargo fetch` leaves it.
    #[allow(clippy::disallowed_methods)] // test scaffolding builds cargo's layout
    fn fetched(test: &str) -> (Scratch, Published) {
        let home = Scratch::new(&format!("verdict-published-{test}"));
        let src = home.join("registry/src/index.crates.io-0");
        let cache = home.join("registry/cache/index.crates.io-0");
        let dir = src.join("charpente-sim-0.8.2");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let download = cache.join("charpente-sim-0.8.2.crate");
        // Without it macOS's tar packs the files' metadata beside them.
        let tar = Command::new("tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&download)
            .arg("-C")
            .arg(&src)
            .arg("charpente-sim-0.8.2")
            .status()
            .unwrap();
        assert!(tar.success());
        std::fs::write(dir.join(".cargo-ok"), "{\"v\":1}").unwrap();
        let checksum = format!("{:x}", Sha256::digest(std::fs::read(&download).unwrap()));
        let published = Published {
            name: "charpente-sim".into(),
            version: "0.8.2".into(),
            source: crate::verdict::app::CRATES_IO.into(),
            dir,
            checksum: Some(checksum),
        };
        (home, published)
    }

    /// What the refusal says differs, `None` when nothing does.
    fn refused(home: &Scratch, c: &Published) -> Option<String> {
        let err = check(std::slice::from_ref(c), &home.join("scratch")).err()?;
        let what = err.strip_prefix(
            "charpente verdict: charpente-sim 0.8.2 is not as its registry published it: ",
        );
        let what = what.unwrap_or_else(|| panic!("{err}"));
        let (what, rest) = what.split_once(". ").unwrap();
        assert!(
            rest.contains(&format!("Fix: delete {} and ", c.dir.display())),
            "{rest}"
        );
        Some(what.replace(&home.display().to_string(), "HOME"))
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // the test edits cargo's copy
    fn an_unpacked_copy_is_compared_file_by_file_with_its_download() {
        let (home, c) = fetched("edited");
        assert_eq!(refused(&home, &c), None);
        let says = |what: &str| {
            Some(format!(
                "HOME/registry/src/index.crates.io-0/charpente-sim-0.8.2/{what}"
            ))
        };
        // cargo builds a build.rs that it finds, with no line in the manifest.
        std::fs::write(c.dir.join("build.rs"), "fn main() {}\n").unwrap();
        assert_eq!(refused(&home, &c), says("build.rs is not in the download"));
        std::fs::remove_file(c.dir.join("build.rs")).unwrap();
        assert_eq!(refused(&home, &c), None);
        std::fs::write(c.dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        assert_eq!(refused(&home, &c), says("src/lib.rs differs"));
        std::fs::remove_file(c.dir.join("src/lib.rs")).unwrap();
        assert_eq!(refused(&home, &c), says("src/lib.rs is missing"));
        // The file behind a link can change after the comparison.
        #[cfg(unix)]
        {
            std::fs::write(home.join("elsewhere.rs"), "pub fn f() {}\n").unwrap();
            std::os::unix::fs::symlink(home.join("elsewhere.rs"), c.dir.join("src/lib.rs"))
                .unwrap();
            assert_eq!(refused(&home, &c), says("src/lib.rs differs"));
        }
    }

    /// cargo packs a file named `._x` as it is. macOS's tar doesn't pack one at
    /// all, so this download is written by hand.
    #[test]
    #[allow(clippy::disallowed_methods)] // the test writes a download of its own
    fn a_file_that_looks_like_macos_metadata_is_compared_as_it_is() {
        let (home, mut c) = fetched("metadata");
        let text = "pub fn g() {}\n";
        let mut tar = vec![0u8; 512];
        let mut put = |at: usize, field: &str| {
            tar[at..at + field.len()].copy_from_slice(field.as_bytes());
        };
        put(0, "charpente-sim-0.8.2/src/._other.rs");
        put(100, "0000644\0");
        put(124, &format!("{:011o}\0", text.len()));
        put(136, "00000000000\0");
        put(148, "        0");
        put(257, "ustar\x0000");
        let sum: u32 = tar.iter().map(|b| u32::from(*b)).sum();
        tar[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        tar.extend(text.as_bytes());
        tar.resize(512 * 4, 0);
        let plain = home.join("registry/cache/index.crates.io-0/charpente-sim-0.8.2.crate");
        std::fs::write(&plain, tar).unwrap();
        let zipped = Command::new("gzip")
            .arg("-nc")
            .arg(&plain)
            .output()
            .unwrap();
        c.checksum = Some(format!("{:x}", Sha256::digest(&zipped.stdout)));
        std::fs::write(&plain, zipped.stdout).unwrap();
        std::fs::remove_dir_all(&c.dir).unwrap();
        std::fs::create_dir_all(c.dir.join("src")).unwrap();
        std::fs::write(c.dir.join("src/._other.rs"), text).unwrap();
        assert_eq!(refused(&home, &c), None);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // the test edits cargo's download
    fn a_download_is_held_to_the_lockfiles_checksum() {
        let (home, mut c) = fetched("download");
        let file = "HOME/registry/cache/index.crates.io-0/charpente-sim-0.8.2.crate";
        let wrong = Some(format!("{file} doesn't have the checksum in Cargo.lock"));
        let checksum = c.checksum.take();
        assert_eq!(refused(&home, &c), wrong);
        c.checksum = checksum;
        let download = home.join(file.strip_prefix("HOME/").unwrap());
        std::fs::write(&download, "not a crate").unwrap();
        assert_eq!(refused(&home, &c), wrong);
        // A source that stands in for the registry leaves no download there.
        std::fs::remove_file(&download).unwrap();
        let stand_ins = check(std::slice::from_ref(&c), &home.join("scratch")).unwrap();
        assert_eq!(stand_ins.len(), 1);
    }
}
