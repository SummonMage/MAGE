//! Offline provisioning. The global pins, never a receipt in the cache, are the
//! authority for the bytes passed to RTen. A license declaration is not a grant.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MIB: u64 = 1024 * 1024;
const USAGE: &str = "Use models check|install|remove vision|caption|planner|ocr|wav2vec.";
const LICENSE: &str = "Declare a short license ID in the global model settings or MAGE_ASSIST_WAV2VEC_LICENSE before installing.";
#[cfg(target_os = "linux")]
const PRIVATE: &str = "Cannot access a private Assist model cache.";
const FILE_ERROR: &str = "Expected a bounded, regular local model file.";

pub(super) struct Graph {
    path: PathBuf,
    size: Option<u64>,
    limit: u64,
    digest: [u8; 32],
}

impl Graph {
    pub(super) fn new(
        path: &Path,
        size: Option<u64>,
        limit: u64,
        pin: &str,
    ) -> Result<Self, String> {
        if !path.is_absolute() || size.is_some_and(|n| !(1..=limit).contains(&n)) {
            return Err("Use an absolute model path and a size within the model limit.".into());
        }
        let mut digest = [0; 32];
        hex::decode_to_slice(pin, &mut digest).map_err(|_| "Invalid model SHA-256.")?;
        Ok(Self {
            path: path.to_owned(),
            size,
            limit,
            digest,
        })
    }

    fn open(&self, path: &Path) -> Result<(File, u64), String> {
        if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(FILE_ERROR.into());
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
        }
        let file = options.open(path).map_err(|_| FILE_ERROR)?;
        let meta = file.metadata().map_err(|_| FILE_ERROR)?;
        if !meta.is_file()
            || !(1..=self.limit).contains(&meta.len())
            || self.size.is_some_and(|size| size != meta.len())
        {
            return Err(FILE_ERROR.into());
        }
        Ok((file, meta.len()))
    }

    #[cfg(test)]
    pub(super) fn source_bytes(&self) -> Result<Vec<u8>, String> {
        self.verify(self.open(&self.path)?, &|| Ok(()))
    }

    fn verify(
        &self,
        (mut file, size): (File, u64),
        check: &impl Fn() -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size as usize)
            .map_err(|_| "Cannot allocate the model buffer.")?;
        let mut hash = Sha256::new();
        while bytes.len() < size as usize {
            check()?;
            let start = bytes.len();
            bytes.resize((start + MIB as usize).min(size as usize), 0);
            file.read_exact(&mut bytes[start..])
                .map_err(|_| FILE_ERROR)?;
            hash.update(&bytes[start..]);
        }
        if file.read(&mut [0]).map_err(|_| FILE_ERROR)? != 0 || hash.finalize()[..] != self.digest {
            return Err("Model size or SHA-256 mismatch.".into());
        }
        Ok(bytes)
    }
}

pub(super) struct Bundle<const N: usize> {
    pub name: &'static str,
    pub license: Option<String>,
    pub graphs: [Graph; N],
}

fn license(id: Option<&str>) -> Result<&str, String> {
    id.filter(|s| {
        (1..=80).contains(&s.len())
            && s.as_bytes()[0].is_ascii_alphanumeric()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            && !matches!(
                s.to_ascii_uppercase().as_str(),
                "UNKNOWN" | "NONE" | "NOASSERTION"
            )
    })
    .ok_or_else(|| LICENSE.into())
}

fn rten_header(bytes: &[u8]) -> bool {
    // RTen v2 has a 32-byte header. Earlier models start with the FlatBuffer,
    // whose file identifier follows the four-byte root offset.
    (bytes.len() >= 32 && bytes.starts_with(b"RTEN")) || bytes.get(4..8) == Some(b"RTEN".as_slice())
}

#[cfg(target_os = "linux")]
fn memory(bytes: u64) -> Result<(), String> {
    // This is a headroom estimate, not an upper bound on a graph's working set.
    let available = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            let line = info.lines().find_map(|s| s.strip_prefix("MemAvailable:"))?;
            line.split_whitespace().next()?.parse::<u64>().ok()
        })
        .ok_or("Cannot check available RAM for the local model.")?;
    let needed = 2 * bytes + 128 * MIB;
    if available.saturating_mul(1024) < needed {
        return Err(format!(
            "Local model needs about {} MiB free.",
            needed.div_ceil(MIB)
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn root() -> Result<PathBuf, String> {
    let path = crate::config::data_dir().join("assist-models");
    if !path.is_absolute() {
        return Err(PRIVATE.into());
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn private(path: &Path, directory: bool) -> Result<fs::Metadata, String> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.symlink_metadata().map_err(|_| PRIVATE)?;
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || if directory {
            !meta.is_dir()
        } else {
            !meta.is_file() || meta.nlink() != 1
        }
    {
        return Err(PRIVATE.into());
    }
    Ok(meta)
}

#[cfg(target_os = "linux")]
fn installed(name: &str) -> Result<Option<PathBuf>, String> {
    let root = root()?;
    let dir = root.join(name);
    for path in [&root, &dir] {
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => private(path, true)?,
        };
    }
    Ok(Some(dir))
}

impl<const N: usize> Bundle<N> {
    fn active(&self) -> Result<Option<PathBuf>, String> {
        #[cfg(target_os = "linux")]
        if let Some(dir) = installed(self.name)? {
            let id = license(self.license.as_deref())?;
            let receipt = dir.join("license");
            let meta = private(&receipt, false)?;
            if meta.len() != id.len() as u64
                || fs::read_to_string(receipt).map_err(|_| PRIVATE)? != id
            {
                return Err("Cached model license changed. Remove and reinstall it.".into());
            }
            return Ok(Some(dir));
        }
        Ok(None)
    }

    fn read(
        &self,
        cache: Option<&Path>,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<[Vec<u8>; N], String> {
        let mut files = Vec::new();
        for (index, graph) in self.graphs.iter().enumerate() {
            check()?;
            let path = cache.map(|dir| dir.join(format!("{index}.rten")));
            #[cfg(target_os = "linux")]
            if let Some(path) = &path {
                private(path, false)?;
            }
            files.push(graph.open(path.as_deref().unwrap_or(&graph.path))?);
        }
        #[cfg(target_os = "linux")]
        memory(files.iter().map(|(_, n)| n).sum())?;
        let mut bytes = std::array::from_fn(|_| Vec::new());
        for ((dest, graph), file) in bytes.iter_mut().zip(&self.graphs).zip(files) {
            *dest = graph.verify(file, &check)?;
        }
        check()?;
        Ok(bytes)
    }

    pub(super) fn load(
        &self,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<[Vec<u8>; N], String> {
        self.read(self.active()?.as_deref(), check)
    }

    fn manage(
        self,
        install: bool,
        review: &impl Fn(String) -> bool,
        progress: &impl Fn(String) -> bool,
    ) -> Result<String, String> {
        let name = self.name;
        let cache = self.active()?;
        let id = self
            .license
            .as_deref()
            .map(|s| license(Some(s)))
            .transpose()?;
        if install && cache.is_some() {
            return Err("Remove the installed model before replacing it.".into());
        }
        if install && id.is_none() {
            return Err(LICENSE.into());
        }
        if !progress(format!(
            "Checking local {name} model files and SHA-256 pins."
        )) {
            return Err("Stopped.".into());
        }
        let bytes = self.read(cache.as_deref(), super::check)?;
        if !bytes.iter().all(|graph| rten_header(graph)) {
            return Err("Expected local RTen model files.".into());
        }
        let size = bytes.iter().map(|b| b.len() as u64).sum::<u64>();
        if !install {
            let origin = if cache.is_some() { "cache" } else { "source" };
            let id = id.unwrap_or("undeclared; installation disabled");
            return Ok(format!(
                "{name} {origin}: {size} bytes verified. Declared license: {id}. Graph compatibility not checked."
            ));
        }
        let id = id.ok_or(LICENSE)?;
        if !review(format!(
            "Cache {name} ({size} bytes, declared license {id})? Confirm you trust the pinned graphs and have permission to copy and run them."
        )) {
            return Err("Model installation declined.".into());
        }
        super::check()?;
        #[cfg(target_os = "linux")]
        provision(&root()?, name, id, &bytes, size, progress)?;
        Ok(format!(
            "Cached the pinned local {name} model. Graph compatibility not checked."
        ))
    }
}

#[cfg(target_os = "linux")]
fn provision(
    root: &Path,
    name: &str,
    id: &str,
    bytes: &[Vec<u8>],
    size: u64,
    progress: &impl Fn(String) -> bool,
) -> Result<(), String> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    super::ensure_root(root)?;
    private(root, true)?;
    let directory = File::open(root).map_err(|_| PRIVATE)?;
    let mut space = std::mem::MaybeUninit::uninit();
    // SAFETY: The descriptor stays live. fstatvfs initializes the buffer on success.
    let space = unsafe {
        if libc::fstatvfs(directory.as_raw_fd(), space.as_mut_ptr()) != 0 {
            return Err("Cannot check free model cache space.".into());
        }
        space.assume_init()
    };
    if u128::from(space.f_bavail) * u128::from(space.f_frsize) < u128::from(size + 64 * MIB) {
        return Err("Not enough disk space for the model and 64 MiB reserve.".into());
    }
    let stage = root.join(uuid::Uuid::new_v4().to_string());
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(|_| PRIVATE)?;
    let write = |path: PathBuf, data: &[u8]| -> Result<(), String> {
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| PRIVATE)?;
        for chunk in data.chunks(MIB as usize) {
            super::check()?;
            file.write_all(chunk)
                .map_err(|_| "Cannot write model cache.")?;
        }
        file.sync_all()
            .map_err(|_| "Cannot sync model cache.".into())
    };
    // Publish the entire OCR pair and receipt together, never just one graph.
    let result = (|| {
        write(stage.join("license"), id.as_bytes())?;
        for (index, graph) in bytes.iter().enumerate() {
            if !progress(format!(
                "Caching {name} graph {} of {}.",
                index + 1,
                bytes.len()
            )) {
                return Err("Stopped.".into());
            }
            write(stage.join(format!("{index}.rten")), graph)?;
        }
        super::check()?;
        fs::rename(&stage, root.join(name)).map_err(|_| "Cannot publish model cache.".into())
    })();
    if result.is_err() {
        for index in 0..bytes.len() {
            let _ = fs::remove_file(stage.join(format!("{index}.rten")));
        }
        let _ = fs::remove_file(stage.join("license"));
        let _ = fs::remove_dir(stage);
    }
    result
}

#[cfg(target_os = "linux")]
fn remove(name: &str, review: &impl Fn(String) -> bool) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    let dir = installed(name)?.ok_or("No cached model to remove.")?;
    let mut files = vec!["license", "0.rten"];
    if name == "ocr" {
        files.push("1.rten");
    }
    let identity = || {
        let mut entries = vec![private(&dir, true)?];
        if fs::read_dir(&dir).map_err(|_| PRIVATE)?.count() != files.len() {
            return Err(PRIVATE.to_owned());
        }
        for file in &files {
            entries.push(private(&dir.join(file), false)?);
        }
        Ok(entries
            .iter()
            .map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
            .collect::<Vec<_>>())
    };
    let before = identity()?;
    if !review(format!(
        "Remove the cached {name} model? Configured source files remain in use."
    )) {
        return Err("Model removal declined.".into());
    }
    super::check()?;
    if installed(name)?.as_ref() != Some(&dir) || identity()? != before {
        return Err("Cached model changed during review.".into());
    }
    // Stop exposing the bundle as a unit before deleting its known files.
    let retired = root()?.join(uuid::Uuid::new_v4().to_string());
    fs::rename(&dir, &retired).map_err(|_| PRIVATE)?;
    for file in files {
        fs::remove_file(retired.join(file)).map_err(|_| PRIVATE)?;
    }
    fs::remove_dir(retired).map_err(|_| PRIVATE)?;
    Ok(format!("Removed the cached {name} model."))
}

pub(super) fn manage(
    args: &str,
    readonly: bool,
    review: &impl Fn(String) -> bool,
    progress: &impl Fn(String) -> bool,
) -> Result<String, String> {
    let (action, name) = args.split_once(' ').ok_or(USAGE)?;
    if !matches!(action, "check" | "install" | "remove")
        || !matches!(name, "vision" | "caption" | "planner" | "ocr" | "wav2vec")
    {
        return Err(USAGE.into());
    }
    #[cfg(not(feature = "assist-audio"))]
    if name == "wav2vec" {
        return Err("Wav2Vec2 also requires assist-audio.".into());
    }
    if action != "check" {
        if readonly {
            return Err("Model changes require control.".into());
        }
        #[cfg(not(target_os = "linux"))]
        return Err("The private model cache requires Linux.".into());
        #[cfg(target_os = "linux")]
        if action == "remove" {
            return remove(name, review);
        }
    }
    let install = action == "install";
    match name {
        "vision" => super::vision::bundle()?.manage(install, review, progress),
        "caption" => super::vision::language_bundle("caption")?.manage(install, review, progress),
        "planner" => super::vision::language_bundle("planner")?.manage(install, review, progress),
        "ocr" => super::ocr::bundle()?.manage(install, review, progress),
        #[cfg(feature = "assist-audio")]
        "wav2vec" => super::embedded::bundle()?.manage(install, review, progress),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_a_plain_license_declaration() {
        assert_eq!(license(Some("Apache-2.0")).unwrap(), "Apache-2.0");
        assert!(license(None).is_err());
        for id in ["", "None", "unknown", "NOASSERTION", "MIT\nYes", "../x"] {
            assert!(license(Some(id)).is_err());
        }
    }

    #[test]
    fn recognizes_model_identifiers_but_not_download_error_pages() {
        assert!(rten_header(b"\x10\0\0\0RTEN..."));
        let mut header = [0; 32];
        header[..4].copy_from_slice(b"RTEN");
        assert!(rten_header(&header));
        assert!(!rten_header(b"RTEN"));
        assert!(!rten_header(b"<html>Access denied</html>"));
    }

    #[test]
    fn rejects_paths_and_read_only_mutations_before_review() {
        for request in [
            "install vision",
            "remove ocr",
            "check ../vision",
            "install /tmp",
        ] {
            assert!(manage(request, true, &|_| panic!(), &|_| panic!()).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_links_and_changed_bytes() {
        let tmp = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        super::super::ensure_root(&tmp).unwrap();
        let source = tmp.join("input");
        let link = tmp.join("link");
        fs::write(&source, b"one").unwrap();
        std::os::unix::fs::symlink(&source, &link).unwrap();
        let graph = Graph::new(&source, None, 3, &hex::encode(Sha256::digest(b"one"))).unwrap();
        assert!(graph.open(&link).is_err());
        let handle = graph.open(&source).unwrap();
        fs::write(&source, b"two").unwrap();
        assert!(graph.verify(handle, &|| Ok(())).is_err());
        fs::remove_file(link).unwrap();
        fs::remove_file(source).unwrap();
        fs::remove_dir(tmp).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancelling_second_graph_does_not_publish_a_partial_ocr_bundle() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let data = [vec![1], vec![2]];
        let result = provision(&root, "ocr", "MIT", &data, 2, &|msg| {
            !msg.contains("2 of 2")
        });
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        provision(&root, "ocr", "MIT", &data, 2, &|_| true).unwrap();
        assert_eq!(fs::read(root.join("ocr/0.rten")).unwrap(), data[0]);
        assert_eq!(fs::read(root.join("ocr/1.rten")).unwrap(), data[1]);
        assert_eq!(fs::read(root.join("ocr/license")).unwrap(), b"MIT");
        fs::remove_dir_all(root).unwrap();
    }
}
