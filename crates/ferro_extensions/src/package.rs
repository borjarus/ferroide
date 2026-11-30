//! Extension packages: a `.ferroext` file is a gzipped tar of the
//! extension's folder (`extension.toml` at its root), identified by its
//! SHA-256 and signed with Ed25519 by its publisher.
//!
//! The signature covers the archive's SHA-256 digest. A registry entry
//! carries the digest, the signature and the publisher's key id; FerroIDE
//! installs a package only when the digest matches and the signature
//! verifies with a key the user trusts ([`TrustedKeys`]).

use std::{
    collections::BTreeMap,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{Signature, Signer as _, SigningKey, Verifier as _, VerifyingKey};
use sha2::{Digest as _, Sha256};

use crate::manifest::ExtensionManifest;

/// File name extension of packages.
pub const PACKAGE_EXTENSION: &str = "ferroext";
/// The largest unpacked package.
const MAX_UNPACKED: u64 = 256 << 20;

/// Lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Pack an extension folder. Build output (`target/`), VCS folders and
/// hidden files are left out; the manifest must be valid. Entries are
/// sorted and timestamps zeroed, so the same folder packs to the same
/// bytes.
pub fn pack(dir: &Path) -> Result<(ExtensionManifest, Vec<u8>)> {
    let manifest = read_manifest(dir)?;
    if let Some(wasm) = &manifest.wasm
        && !dir.join(wasm).is_file()
    {
        bail!(
            "{}: {wasm} is missing (build the component first)",
            dir.display()
        );
    }
    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    files.sort();
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let mut tar = tar::Builder::new(encoder);
    tar.mode(tar::HeaderMode::Deterministic);
    for rel in files {
        let path = dir.join(&rel);
        let data = fs::read(&path).with_context(|| path.display().to_string())?;
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_cksum();
        let name = rel.to_string_lossy().replace('\\', "/");
        tar.append_data(&mut header, name, data.as_slice())?;
    }
    let bytes = tar.into_inner()?.finish()?;
    Ok((manifest, bytes))
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "target" || name == "Cargo.lock" {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(root, &path, out)?;
        } else {
            out.push(path.strip_prefix(root)?.to_path_buf());
        }
    }
    Ok(())
}

/// Read and validate `<dir>/extension.toml`.
pub fn read_manifest(dir: &Path) -> Result<ExtensionManifest> {
    let path = dir.join("extension.toml");
    let text = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    Ok(ExtensionManifest::parse(&text)?)
}

/// Unpack a package into `dest` (which must not exist), refusing entries
/// that would land outside it, links, and more than 256 MiB.
pub fn unpack(bytes: &[u8], dest: &Path) -> Result<ExtensionManifest> {
    if dest.exists() {
        bail!("{} already exists", dest.display());
    }
    fs::create_dir_all(dest)?;
    let result = (|| -> Result<ExtensionManifest> {
        let decoder = flate2::read::GzDecoder::new(bytes);
        let mut archive = tar::Archive::new(decoder);
        let mut total = 0u64;
        for entry in archive.entries()? {
            let mut entry = entry?;
            let kind = entry.header().entry_type();
            if !(kind.is_file() || kind.is_dir()) {
                bail!("package contains a link or a special file");
            }
            let path = entry.path()?.into_owned();
            let text = path.to_string_lossy().into_owned();
            if !crate::manifest::relative_inside(&text) {
                bail!("package entry {text:?} points outside the extension");
            }
            total += entry.header().size()?;
            if total > MAX_UNPACKED {
                bail!("package is larger than {} MiB unpacked", MAX_UNPACKED >> 20);
            }
            if kind.is_dir() {
                fs::create_dir_all(dest.join(&path))?;
                continue;
            }
            let target = dest.join(&path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut data = Vec::new();
            (&mut entry).take(MAX_UNPACKED).read_to_end(&mut data)?;
            fs::write(&target, data)?;
        }
        read_manifest(dest)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(dest);
    }
    result
}

/// A new publisher key pair: (secret, public), base64 of 32 bytes each.
pub fn generate_key() -> (String, String) {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).expect("the operating system's random source");
    let key = SigningKey::from_bytes(&secret);
    (
        BASE64.encode(key.to_bytes()),
        BASE64.encode(key.verifying_key().to_bytes()),
    )
}

/// The public key of a secret key (both base64).
pub fn public_key(secret: &str) -> Result<String> {
    Ok(BASE64.encode(signing_key(secret)?.verifying_key().to_bytes()))
}

fn signing_key(secret: &str) -> Result<SigningKey> {
    let bytes: [u8; 32] = BASE64
        .decode(secret.trim())
        .context("secret key is not base64")?
        .try_into()
        .map_err(|_| anyhow::anyhow!("secret key must be 32 bytes"))?;
    Ok(SigningKey::from_bytes(&bytes))
}

/// Sign a package: base64 of the Ed25519 signature of its SHA-256 digest.
pub fn sign(package: &[u8], secret: &str) -> Result<String> {
    let digest = Sha256::digest(package);
    Ok(BASE64.encode(signing_key(secret)?.sign(&digest).to_bytes()))
}

/// Publishers' public keys the user trusts, by key id.
#[derive(Debug, Clone, Default)]
pub struct TrustedKeys(pub BTreeMap<String, String>);

/// Why a package was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("the package's SHA-256 {actual} does not match the registry's {expected}")]
    Digest { expected: String, actual: String },
    #[error("the package is not signed")]
    Unsigned,
    #[error("the package is signed with key {0:?}, which is not trusted")]
    UnknownKey(String),
    #[error("the signature does not match the package")]
    BadSignature,
    #[error("malformed key or signature: {0}")]
    Malformed(String),
}

impl TrustedKeys {
    /// Check a package against its registry entry: the digest always, the
    /// signature unless unsigned packages are allowed and there is none.
    pub fn verify(
        &self,
        package: &[u8],
        sha256: &str,
        signature: Option<&str>,
        key_id: Option<&str>,
        allow_unsigned: bool,
    ) -> Result<(), VerifyError> {
        let actual = sha256_hex(package);
        if !actual.eq_ignore_ascii_case(sha256.trim()) {
            return Err(VerifyError::Digest {
                expected: sha256.to_string(),
                actual,
            });
        }
        let (signature, key_id) = match (signature, key_id) {
            (Some(s), Some(k)) if !s.is_empty() => (s, k),
            _ if allow_unsigned => return Ok(()),
            _ => return Err(VerifyError::Unsigned),
        };
        let key = self
            .0
            .get(key_id)
            .ok_or_else(|| VerifyError::UnknownKey(key_id.to_string()))?;
        let key: [u8; 32] = BASE64
            .decode(key.trim())
            .map_err(|e| VerifyError::Malformed(e.to_string()))?
            .try_into()
            .map_err(|_| VerifyError::Malformed("public key must be 32 bytes".into()))?;
        let key =
            VerifyingKey::from_bytes(&key).map_err(|e| VerifyError::Malformed(e.to_string()))?;
        let signature: [u8; 64] = BASE64
            .decode(signature.trim())
            .map_err(|e| VerifyError::Malformed(e.to_string()))?
            .try_into()
            .map_err(|_| VerifyError::Malformed("signature must be 64 bytes".into()))?;
        let digest = Sha256::digest(package);
        key.verify(&digest, &Signature::from_bytes(&signature))
            .map_err(|_| VerifyError::BadSignature)
    }
}
