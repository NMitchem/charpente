//! Whether the registry crates an app builds are the ones their registry
//! published. cargo checks a crate's checksum when it downloads it and never
//! reads the unpacked copy again, which anyone on the machine can edit. cargo
//! builds the edit under an unchanged `Cargo.lock`, and keeps what it built
//! after the edit is gone.

use super::app::Published;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Refuses when a file of `crates` differs from the download that
/// `Cargo.lock`'s checksum names, which it unpacks under `scratch`. Answers
/// those cargo holds no download for: another source stands in for their
/// registry (a vendored directory, a local registry).
pub fn check<'a>(crates: &'a [Published], scratch: &Path) -> Result<Vec<&'a Published>, String> {
    let scratch = scratch.join("published");
    let mut stand_ins = Vec::new();
    for c in crates {
        match download(c) {
            Some(download) => compare(c, &download, &scratch)?,
            None => stand_ins.push(c),
        }
    }
    super::clear(&scratch)?;
    Ok(stand_ins)
}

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
    let unpacked = super::spawn("tar")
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
        Some(f) => Err(refusal(format!("{} differs", c.dir.join(f).display()))),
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
        let tar = Command::new("tar")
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
        let (what, rest) = what.expect("names the crate").split_once(". ").unwrap();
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
        let differs = |file: &str| {
            Some(format!(
                "HOME/registry/src/index.crates.io-0/charpente-sim-0.8.2/{file} differs"
            ))
        };
        // cargo builds a build.rs that it finds, with no line in the manifest.
        std::fs::write(c.dir.join("build.rs"), "fn main() {}\n").unwrap();
        assert_eq!(refused(&home, &c), differs("build.rs"));
        std::fs::remove_file(c.dir.join("build.rs")).unwrap();
        assert_eq!(refused(&home, &c), None);
        std::fs::write(c.dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        assert_eq!(refused(&home, &c), differs("src/lib.rs"));
        std::fs::remove_file(c.dir.join("src/lib.rs")).unwrap();
        assert_eq!(refused(&home, &c), differs("src/lib.rs"));
        // The file behind a link can change after the comparison.
        #[cfg(unix)]
        {
            std::fs::write(home.join("elsewhere.rs"), "pub fn f() {}\n").unwrap();
            std::os::unix::fs::symlink(home.join("elsewhere.rs"), c.dir.join("src/lib.rs"))
                .unwrap();
            assert_eq!(refused(&home, &c), differs("src/lib.rs"));
        }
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
