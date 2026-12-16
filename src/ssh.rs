use russh::{
    client,
    keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key},
};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub const MAX_KEY_BYTES: usize = 16 * 1024;

fn key_path(id: i32) -> PathBuf {
    std::env::var_os("SSH_KEY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".energilab-ssh"))
        .join(format!("{id}.key"))
}

fn parse_key(bytes: &[u8]) -> Option<PrivateKey> {
    let text = std::str::from_utf8(bytes).ok()?;
    let key = decode_secret_key(text.trim(), None).ok()?;
    (key.algorithm() == Algorithm::Ed25519).then_some(key)
}

pub fn key_exists(id: i32) -> bool {
    key_path(id).is_file()
}

pub fn store_key(id: i32, bytes: &[u8]) -> io::Result<()> {
    store_key_at(&key_path(id), bytes)
}

fn store_key_at(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_KEY_BYTES || parse_key(bytes).is_none() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Ugyldig SSH-nøgle"));
    }
    let directory = path.parent().expect("Key path has a parent");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn remove_key(id: i32) -> io::Result<()> {
    match fs::remove_file(key_path(id)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub async fn connect(
    id: i32,
    username: &str,
    host: &str,
    port: u16,
) -> Result<client::Handle<Client>, &'static str> {
    let bytes = tokio::fs::read(key_path(id))
        .await
        .map_err(|_| "Kunne ikke læse SSH-nøglen. Upload en nøgle i SUT-opsætningen.")?;
    let private_key = parse_key(&bytes).ok_or("Den gemte SSH-nøgle er ugyldig.")?;
    let authenticate = async {
        let config = Arc::new(client::Config::default());
        let mut session = client::connect(config, (host, port), Client)
            .await
            .map_err(|_| "SSH-forbindelsen fejlede. Kontrollér adresse og port.")?;
        let key = PrivateKeyWithHashAlg::new(Arc::new(private_key), None);
        let auth = session.authenticate_publickey(username, key)
            .await
            .map_err(|_| "SSH-login fejlede.")?;
        if !auth.success() {
            return Err("Serveren afviste SSH-nøglen. Kontrollér brugernavn og authorized_keys.");
        }
        Ok(session)
    };

    tokio::time::timeout(Duration::from_secs(10), authenticate)
        .await
        .map_err(|_| "SSH-forbindelsen fik timeout.")?
}

pub struct Client;

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::ssh_key::{LineEnding, private::{Ed25519Keypair, KeypairData}};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn invalid_upload_preserves_private_key() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("keys").join("1.key");
        let keypair = Ed25519Keypair::from_seed(&[7; 32]);
        let key = PrivateKey::new(KeypairData::Ed25519(keypair), "test").unwrap();
        let encoded = key.to_openssh(LineEnding::LF).unwrap();

        store_key_at(&path, encoded.as_bytes()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(store_key_at(&path, b"invalid replacement").is_err());
        assert_eq!(fs::read(&path).unwrap(), encoded.as_bytes());
    }
}
