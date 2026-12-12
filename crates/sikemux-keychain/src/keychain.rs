//! The data protection keychain, in the access group Sikemux's provisioning
//! profiles grant only to its own app and core. No other program can read,
//! replace or delete an item there, and an item never leaves this host.

use security_framework::access_control::{ProtectionMode, SecAccessControl};
use security_framework::base::Error;
use security_framework::passwords::{self, PasswordOptions};

use crate::{KeychainError, KeychainResult};

const ACCESS_GROUP: &str = "D577WD6Z5U.com.nodelike.sikemux";
const NOT_FOUND: i32 = -25300;
const MISSING_ENTITLEMENT: i32 = -34018;

fn failed(error: Error) -> KeychainError {
    if error.code() == MISSING_ENTITLEMENT {
        return KeychainError::Failed(
            "this copy of Sikemux is not signed to reach its keychain; install it again".into(),
        );
    }
    KeychainError::Failed(format!("the keychain would not do it: {error}"))
}

fn options(service: &str, account: &str) -> PasswordOptions {
    let mut options = PasswordOptions::new_generic_password(service, account);
    options.use_protected_keychain();
    options.set_access_group(ACCESS_GROUP);
    options
}

pub(crate) fn read(service: &str, account: &str) -> KeychainResult<Option<String>> {
    match passwords::generic_password(options(service, account)) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned())
            .filter(|secret| !secret.is_empty())),
        Err(error) if error.code() == NOT_FOUND => Ok(None),
        Err(error) => Err(failed(error)),
    }
}

pub(crate) fn write(service: &str, account: &str, secret: &str) -> KeychainResult<()> {
    let mut options = options(service, account);
    let protection = SecAccessControl::create_with_protection(
        Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
        0,
    )
    .map_err(failed)?;
    options.set_access_control(protection);
    passwords::set_generic_password_options(secret.as_bytes(), options).map_err(failed)
}

pub(crate) fn delete(service: &str, account: &str) -> KeychainResult<()> {
    match passwords::delete_generic_password_options(options(service, account)) {
        Err(error) if error.code() != NOT_FOUND => Err(failed(error)),
        _ => Ok(()),
    }
}
