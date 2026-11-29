use super::{ConfigError, Protocol};

pub(crate) fn bambu_credentials(value: &str) -> Option<(&str, &str)> {
    let (serial, code) = value.split_once(':')?;
    let (serial, code) = (serial.trim(), code.trim());
    (!serial.is_empty()
        && serial.len() <= 63
        && serial.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b':'))
    .then_some((serial, code))
}

const DIGEST_SEPARATOR: char = '\u{1f}';

pub(crate) fn prusalink_digest_credentials(value: &str) -> Option<(&str, &str)> {
    let (username, password) = value
        .strip_prefix(DIGEST_SEPARATOR)?
        .split_once(DIGEST_SEPARATOR)?;
    let username_valid = !username.is_empty()
        && username.len() <= 128
        && username
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b':' | b'"' | b'\\'));
    let password_valid =
        !password.is_empty() && password.len() <= 512 && !password.chars().any(char::is_control);
    (username_valid && password_valid).then_some((username, password))
}

pub(crate) fn prusalink_digest_secret(username: &str, password: &str) -> Option<String> {
    let value = format!("{DIGEST_SEPARATOR}{username}{DIGEST_SEPARATOR}{password}");
    prusalink_digest_credentials(&value)
        .is_some()
        .then_some(value)
}

pub(super) fn validate_connection_secret(protocol: Protocol, key: &str) -> Result<(), ConfigError> {
    if protocol == Protocol::Prusalink && key.starts_with(DIGEST_SEPARATOR) {
        return prusalink_digest_credentials(key)
            .map(|_| ())
            .ok_or_else(prusalink_credential_error);
    }
    validate_secret_header_value(key)
}

pub(super) fn bambu_credential_error() -> ConfigError {
    ConfigError::Validation(
        crate::i18n::t!("printers.form.errors.access_code_required").into_owned(),
    )
}

pub(super) fn prusalink_credential_error() -> ConfigError {
    ConfigError::Validation(crate::i18n::t!("printers.prusalink.credentials").into_owned())
}

pub(super) fn validate_secret_header_value(value: &str) -> Result<(), ConfigError> {
    if value.is_empty()
        || value.len() > 8 * 1024
        || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    {
        return Err(ConfigError::Validation(
            "la credencial debe ser ASCII visible, sin espacios ni controles".to_owned(),
        ));
    }
    Ok(())
}
