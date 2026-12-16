use russh::Error as RusshError;
use russh::keys::PublicKeyOrCertificate;
use russh::*;
use std::sync::Arc;

pub enum ConnectError {
    ConnectionFailed(RusshError),
    AuthFailed(RusshError),
    InvalidCredentials,
}

impl From<RusshError> for ConnectError {
    fn from(err: RusshError) -> Self {
        ConnectError::ConnectionFailed(err)
    }
}

pub async fn connect(
    username: String,
    password: String,
    ip: String,
    port: u16,
) -> Result<russh::client::Handle<Client>, ConnectError> {
    let sh = Client {};
    let config = Arc::new(client::Config::default());

    let mut session = client::connect(config, (ip.as_str(), port), sh)
        .await
        .map_err(ConnectError::ConnectionFailed)?;

    let auth_result = session
        .authenticate_password(username.clone(), password)
        .await
        .map_err(ConnectError::AuthFailed)?;

    if !auth_result.success() {
        return Err(ConnectError::InvalidCredentials);
    }

    Ok(session)
}

pub struct Client {}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}
