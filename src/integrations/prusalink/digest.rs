use std::sync::Mutex;

use digest_auth::{AuthContext, HttpMethod, WwwAuthenticateHeader};
use reqwest::header::{AUTHORIZATION, HeaderValue, WWW_AUTHENTICATE};
use reqwest::{Client, Method, Request, Response, StatusCode};

use super::ReadError;

pub(super) struct Digest {
    username: String,
    password: String,
    challenge: Mutex<Option<WwwAuthenticateHeader>>,
}

impl Digest {
    pub(super) fn new(username: &str, password: &str) -> Self {
        Self {
            username: username.to_owned(),
            password: password.to_owned(),
            challenge: Mutex::new(None),
        }
    }

    fn sign(&self, request: &mut Request) -> Result<bool, ReadError> {
        let mut guard = self.challenge.lock().map_err(|_| ReadError::Credentials)?;
        let Some(challenge) = guard.as_mut() else {
            return Ok(false);
        };
        let uri = &request.url()[url::Position::BeforePath..url::Position::AfterQuery];
        let method = HttpMethod::from(request.method().as_str());
        let body = request.body().and_then(reqwest::Body::as_bytes);
        let context =
            AuthContext::new_with_method(&self.username, &self.password, uri, body, method);
        let response = challenge
            .respond(&context)
            .map_err(|_| ReadError::Credentials)?;
        let mut value =
            HeaderValue::from_str(&response.to_string()).map_err(|_| ReadError::Credentials)?;
        value.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, value);
        Ok(true)
    }

    pub(super) async fn send(
        &self,
        client: &Client,
        mut request: Request,
    ) -> Result<Response, ReadError> {
        let safe = matches!(*request.method(), Method::GET | Method::HEAD);
        let retry = if safe { request.try_clone() } else { None };
        if !self.sign(&mut request)? && !safe {
            return Err(ReadError::Credentials);
        }
        let response = client
            .execute(request)
            .await
            .map_err(|_| ReadError::Unreachable)?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        let next = response
            .headers()
            .get_all(WWW_AUTHENTICATE)
            .iter()
            .filter_map(|header| header.to_str().ok())
            .find_map(|value| {
                let (scheme, _) = value.split_once(' ')?;
                scheme.eq_ignore_ascii_case("Digest").then_some(value)
            })
            .and_then(|value| digest_auth::parse(value).ok());
        let usable = next.is_some();
        *self.challenge.lock().map_err(|_| ReadError::Credentials)? = next;
        if usable && let Some(mut retry) = retry {
            self.sign(&mut retry)?;
            return client
                .execute(retry)
                .await
                .map_err(|_| ReadError::Unreachable);
        }
        Ok(response)
    }
}
