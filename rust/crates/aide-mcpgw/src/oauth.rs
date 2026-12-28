//! The authorization server (`oauth.go`): metadata (RFC 8414), the
//! authorization endpoint, the token endpoint (code exchange and refresh
//! with rotation), and revocation (RFC 7009).

use std::collections::BTreeMap;
use std::sync::Arc;

use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::gateway::*;
use crate::gourl::{self, Url, get};
use crate::store::{Authorization, Connection, KIND_ACCESS, KIND_REFRESH, STATE_ACTIVE, STATE_EXPIRED, Token};
use crate::web::{self, Cookie, Req, Resp, oauth_error, write_json};

/// The owner's account on a self-hosted relay (`SingleOwner`).
pub(crate) const OWNER_ACCOUNT: &str = "owner";

impl Gateway {
    pub(crate) fn handle_as_metadata(&self) -> Resp {
        let is = &self.issuer_str;
        write_json(
            StatusCode::OK,
            &json!({
                "issuer": is,
                "authorization_endpoint": format!("{is}/oauth/authorize"),
                "token_endpoint": format!("{is}/oauth/token"),
                "registration_endpoint": format!("{is}/oauth/register"),
                "revocation_endpoint": format!("{is}/oauth/revoke"),
                "response_types_supported": ["code"],
                "response_modes_supported": ["query"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"],
                "revocation_endpoint_auth_methods_supported": ["none"],
                "client_id_metadata_document_supported": true,
                "authorization_response_iss_parameter_supported": true,
            }),
        )
    }

    pub(crate) fn handle_prm(&self) -> Resp {
        write_json(
            StatusCode::OK,
            &json!({
                "resource": self.resource_url,
                "authorization_servers": [self.issuer_str],
                "bearer_methods_supported": ["header"],
                "resource_name": "Aide",
            }),
        )
    }

    /// `sameResource`.
    pub(crate) fn same_resource(&self, v: &str) -> bool {
        let Some(u) = Url::parse(v) else { return false };
        u.scheme.eq_ignore_ascii_case(&self.resource.scheme)
            && u.host.eq_ignore_ascii_case(&self.resource.host)
            && u.path.strip_suffix('/').unwrap_or(&u.path)
                == self.resource.path.strip_suffix('/').unwrap_or(&self.resource.path)
            && u.raw_query.is_empty()
            && u.fragment.is_empty()
    }

    /// `resourceRequired`, for a keyed resource.
    pub(crate) fn resource_required(&self) -> &'static str {
        "resource must be this server's MCP address, as Aide shows it"
    }

    /// `handleAuthorize`.
    pub(crate) async fn handle_authorize(self: &Arc<Self>, r: &Req) -> Resp {
        let q = r.query();
        let (client_id, redirect_uri) = (get(&q, "client_id"), get(&q, "redirect_uri"));
        if client_id.is_empty() || redirect_uri.is_empty() {
            return self.error_page(
                r,
                StatusCode::BAD_REQUEST,
                "The app's request is missing client_id or redirect_uri.",
            );
        }
        if crate::clients::is_cimd(client_id)
            && let Ok(None) = self.db.get_client(client_id)
        {
            if !self.same_resource(get(&q, "resource")) {
                return self.error_page(
                    r,
                    StatusCode::BAD_REQUEST,
                    &format!("The app could not be identified: {}", self.resource_required()),
                );
            }
            if !self.allow_registration(&self.caller_ip(r)) {
                return self.error_page(
                    r,
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many new apps from this address. Try again later.",
                );
            }
        }
        let c = match self.client(client_id).await {
            Err(e) => {
                return self.error_page(r, StatusCode::BAD_REQUEST, &format!("The app could not be identified: {e}"));
            }
            Ok(None) => {
                return self.error_page(
                    r,
                    StatusCode::BAD_REQUEST,
                    "The app is not registered here. Remove the connection in the app and add it again.",
                );
            }
            Ok(Some(c)) => c,
        };
        if !crate::clients::allows_redirect(&c, redirect_uri) {
            return self.error_page(
                r,
                StatusCode::BAD_REQUEST,
                "The app asked to return to an address it did not register.",
            );
        }
        let state = get(&q, "state");
        let fail = |code: &str, desc: &str| {
            redirect_with(
                r,
                redirect_uri,
                &[("error", code), ("error_description", desc), ("state", state), ("iss", &self.issuer_str)],
                HeaderMap::new(),
            )
        };
        let challenge = get(&q, "code_challenge");
        if get(&q, "response_type") != "code" {
            return fail("unsupported_response_type", "only response_type=code");
        }
        if get(&q, "code_challenge_method") != "S256" {
            return fail("invalid_request", "PKCE with code_challenge_method=S256 is required");
        }
        if challenge.len() < 43 || challenge.len() > 128 {
            return fail("invalid_request", "code_challenge must be 43 to 128 characters");
        }
        if !self.same_resource(get(&q, "resource")) {
            return fail("invalid_target", self.resource_required());
        }
        let id = random_token(16);
        let now = self.now();
        let a = Authorization {
            id_hash: hash_secret("authz", &id),
            client_id: c.id.clone(),
            redirect_uri: redirect_uri.to_string(),
            state: state.to_string(),
            code_challenge: challenge.to_string(),
            resource: self.resource_url.clone(),
            created_at: now,
            expires_at: now + AUTHORIZATION_TTL,
            ..Default::default()
        };
        if let Err(e) = self.db.put_authorization(&a) {
            self.error("mcp: record authorization", &[("err", e.to_string())]);
            return self.error_page(
                r,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong. Try connecting again.",
            );
        }
        let mut h = HeaderMap::new();
        h.append(
            header::SET_COOKIE,
            Cookie {
                name: self.authz_cookie(),
                value: &id,
                path: "/",
                max_age: AUTHORIZATION_TTL / 1000,
                http_only: true,
                secure: self.secure_cookies(),
                same_site_lax: true,
            }
            .header(),
        );
        let next = format!("/oauth/consent?id={}", gourl::query_escape(&id));
        web::redirect_with_headers(r, &next, StatusCode::FOUND, h)
    }

    /// `handleToken`.
    pub(crate) async fn handle_token(self: &Arc<Self>, r: &Req) -> Resp {
        let (f, bad) = r.post_form();
        if bad {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "the body must be application/x-www-form-urlencoded",
            );
        }
        if f.contains_key("client_secret") {
            return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client", "public clients only: no client_secret");
        }
        match get(&f, "grant_type") {
            "authorization_code" => self.exchange_code(&f).await,
            "refresh_token" => self.refresh(&f).await,
            _ => oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type", "authorization_code or refresh_token"),
        }
    }

    async fn exchange_code(self: &Arc<Self>, f: &BTreeMap<String, Vec<String>>) -> Resp {
        let now = self.now();
        let hash = hash_secret("code", get(f, "code"));
        let _cl = self.conn_lock(&format!("code:{}", code_family(&hash))).await;
        let (c, first) = match self.db.use_code(&hash, now) {
            Ok(v) => v,
            Err(e) => {
                self.error("mcp: use code", &[("err", e.to_string())]);
                return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "");
            }
        };
        let Some(c) = c else {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown or expired code");
        };
        let family = code_family(&c.hash);
        if !first {
            let _ = self.db.revoke_tokens("", &family, now);
            self.warn(
                "mcp: authorization code reused; its tokens are revoked",
                &[("connection", c.connection_id.clone())],
            );
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the code was already used");
        }
        if now > c.expires_at {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the code expired");
        }
        if get(f, "client_id") != c.client_id {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the code was issued to another client");
        }
        if get(f, "redirect_uri") != c.redirect_uri {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "redirect_uri does not match the authorization request",
            );
        }
        if !get(f, "resource").is_empty() && !self.same_resource(get(f, "resource")) {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_target", self.resource_required());
        }
        if !pkce_matches(get(f, "code_verifier"), &c.code_challenge) {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "code_verifier does not match the code_challenge",
            );
        }
        let _l = self.conn_lock(&format!("oauth:{}", c.connection_id)).await;
        let conn = match self.db.get_connection(&c.connection_id) {
            Ok(Some(conn)) if conn.live() => conn,
            _ => return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the connection has ended"),
        };
        self.issue_tokens(&conn, &c.client_id, &family).await
    }

    async fn refresh(self: &Arc<Self>, f: &BTreeMap<String, Vec<String>>) -> Resp {
        let token_hash = hash_secret("token", get(f, "refresh_token"));
        let t = match self.db.get_token(&token_hash) {
            Ok(t) => t,
            Err(e) => {
                self.error("mcp: refresh", &[("err", e.to_string())]);
                return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "");
            }
        };
        let Some(t) = t.filter(|t| t.kind == KIND_REFRESH) else {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown, expired or revoked refresh token");
        };
        if get(f, "client_id") != t.client_id {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "the refresh token was issued to another client",
            );
        }
        if !get(f, "resource").is_empty() && !self.same_resource(get(f, "resource")) {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_target", self.resource_required());
        }
        let _l = self.conn_lock(&format!("oauth:{}", t.connection_id)).await;
        let now = self.now();
        let t = match self.db.get_token(&token_hash) {
            Ok(t) => t,
            Err(e) => {
                self.error("mcp: refresh", &[("err", e.to_string())]);
                return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "");
            }
        };
        if let Some(t) = &t
            && t.kind == KIND_REFRESH
            && t.revoked_at != 0
            && t.rotated_at != 0
        {
            // A rotated token that is presented again after its retry: stolen.
            let _ = self.db.revoke_tokens("", &t.family_id, now);
            self.warn("mcp: refresh token reused; its family is revoked", &[("connection", t.connection_id.clone())]);
        }
        let Some(mut t) = t.filter(|t| t.kind == KIND_REFRESH && t.revoked_at == 0 && now <= t.expires_at) else {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown, expired or revoked refresh token");
        };
        let conn = match self.db.get_connection(&t.connection_id) {
            Ok(Some(conn)) if conn.live() => conn,
            _ => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "the connection has ended; connect again",
                );
            }
        };
        let rotated = match self.db.rotate_token(&t.hash, now) {
            Ok(v) => v,
            Err(_) => return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", ""),
        };
        if !rotated {
            if let Ok(Some(fresh)) = self.db.get_token(&token_hash) {
                t = fresh;
            }
            if t.rotated_at == 0 || now - t.rotated_at > REFRESH_RETRY_WINDOW {
                let _ = self.db.revoke_tokens("", &t.family_id, now);
                self.warn(
                    "mcp: refresh token reused; its family is revoked",
                    &[("connection", t.connection_id.clone())],
                );
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the refresh token was already used");
            }
            if self.db.revoke_tokens("", &t.family_id, now).is_err() {
                return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "");
            }
        }
        self.issue_tokens(&conn, &t.client_id, &t.family_id).await
    }

    /// `issueTokens`.
    async fn issue_tokens(self: &Arc<Self>, conn: &Connection, client_id: &str, family: &str) -> Resp {
        let now = self.now();
        let (mut access_exp, mut refresh_exp) = (now + ACCESS_TTL, now + REFRESH_IDLE);
        if let Some(exp) = crate::connections::grant_expiry(conn)
            && conn.state == STATE_ACTIVE
        {
            if exp <= now {
                let _ = self.end_connection(&conn.id, STATE_EXPIRED, "grant expired").await;
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "the connection has expired; connect again",
                );
            }
            access_exp = access_exp.min(exp);
            refresh_exp = refresh_exp.min(exp);
        }
        let access = format!("hm_at_{}", random_token(32));
        let refresh = format!("hm_rt_{}", random_token(32));
        for (secret, kind, exp) in [(&access, KIND_ACCESS, access_exp), (&refresh, KIND_REFRESH, refresh_exp)] {
            let t = Token {
                hash: hash_secret("token", secret),
                kind: kind.into(),
                connection_id: conn.id.clone(),
                client_id: client_id.into(),
                family_id: family.into(),
                created_at: now,
                expires_at: exp,
                ..Default::default()
            };
            if let Err(e) = self.db.put_token(&t) {
                self.error("mcp: store token", &[("err", e.to_string())]);
                return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "");
            }
        }
        self.touch(conn).await;
        let mut r = write_json(
            StatusCode::OK,
            &json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": (access_exp - now) / 1000,
                "refresh_token": refresh,
            }),
        );
        r.headers_mut().insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        r
    }

    /// `handleRevoke`.
    pub(crate) async fn handle_revoke(self: &Arc<Self>, r: &Req) -> Resp {
        let (f, bad) = r.post_form();
        if bad {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "the body must be application/x-www-form-urlencoded",
            );
        }
        if let Ok(Some(t)) = self.db.get_token(&hash_secret("token", get(&f, "token")))
            && t.client_id == get(&f, "client_id")
        {
            if t.kind == KIND_REFRESH {
                let _ =
                    self.end_connection(&t.connection_id, crate::store::STATE_REVOKED, "disconnected by the app").await;
            } else {
                let _ = self.db.revoke_tokens("", &t.family_id, self.now());
            }
        }
        web::status_only(StatusCode::OK)
    }
}

/// `redirectWith`: base with the values that are not empty set in its query.
pub(crate) fn redirect_with(r: &Req, base: &str, v: &[(&str, &str)], before: HeaderMap) -> Resp {
    let mut u = Url::parse(base).unwrap_or_default();
    let mut q = gourl::parse_query(&u.raw_query).0;
    for (k, val) in v {
        if !val.is_empty() {
            q.insert(k.to_string(), vec![val.to_string()]);
        }
    }
    u.raw_query = gourl::encode_query(&q);
    web::redirect_with_headers(r, &u.string(), StatusCode::FOUND, before)
}

/// `codeFamily`.
pub(crate) fn code_family(code_hash: &[u8]) -> String {
    b64url(&code_hash[..12.min(code_hash.len())])
}

/// `pkceMatches`.
pub(crate) fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    if verifier.len() < 43 || verifier.len() > 128 {
        return false;
    }
    let h = Sha256::digest(verifier.as_bytes());
    b64url(&h).as_bytes().ct_eq(challenge.as_bytes()).into()
}
