use anyhow::Context;
use axum_server::tls_rustls::RustlsConfig;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
};

pub(super) async fn config(
    ip: IpAddr,
    files: Option<(PathBuf, PathBuf)>,
) -> anyhow::Result<Option<RustlsConfig>> {
    if let Some((cert, key)) = files {
        return Ok(Some(RustlsConfig::from_pem_file(cert, key).await?));
    }
    if ip.is_loopback() {
        return Ok(None);
    }
    let file = tokio::task::spawn_blocking(move || identity(&crate::config::data_dir(), ip))
        .await?
        .context("could not create MAGE's self-signed web certificate")?;
    // Both sections are in one private file so they can be published atomically.
    Ok(Some(RustlsConfig::from_pem_file(&file, &file).await?))
}

fn identity(dir: &Path, ip: IpAddr) -> anyhow::Result<PathBuf> {
    let mut ips = vec![
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ];
    if ip.is_unspecified() {
        ips.extend(
            if_addrs::get_if_addrs()?
                .iter()
                .map(if_addrs::Interface::ip),
        );
    } else {
        ips.push(ip);
    }
    ips.sort_unstable();
    ips.dedup();
    let mut names = vec!["localhost".to_owned()];
    names.extend(ips.iter().map(ToString::to_string));

    // Keep the same identity across restarts with the same set of addresses.
    let id = hex::encode(Sha256::digest(names.join(",").as_bytes()));
    let dir = dir.join("web-tls");
    let path = dir.join(format!("{id}.pem"));
    if path.try_exists()? {
        return Ok(path);
    }
    fs::create_dir_all(&dir)?;
    let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(names)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(cert.pem().as_bytes())?;
    tmp.write_all(signing_key.serialize_pem().as_bytes())?;
    match tmp.persist_noclobber(&path) {
        Ok(_) => (),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(err) => return Err(err.into()),
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn generated_identity_is_reused_and_loads_as_tls() {
        let dir = tempfile::tempdir().unwrap();
        let ip = "192.0.2.42".parse().unwrap();
        let path = identity(dir.path(), ip).unwrap();
        let pem = fs::read(&path).unwrap();
        assert_eq!(identity(dir.path(), ip).unwrap(), path);
        assert_eq!(fs::read(&path).unwrap(), pem);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
        assert!(RustlsConfig::from_pem_file(&path, &path).await.is_ok());
    }
}
