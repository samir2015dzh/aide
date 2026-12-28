//! The consent page (`consent.go`): who asks and what for; the owner's
//! account and password, and Connect or Cancel. The right password
//! connects the app at once (the server signs its grant), and the browser
//! goes on to the app. Pages are written as Go's html/template writes them.

use std::sync::Arc;

use http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use http_body_util::Full;
use subtle::ConstantTimeEq;

use crate::consent_text::*;
use crate::gateway::*;
use crate::gourl::{self, Url, get};
use crate::oauth::{OWNER_ACCOUNT, redirect_with};
use crate::store::{Authorization, Client, Code};
use crate::web::{self, Cookie, Req, Resp};

/// `consentData`.
#[derive(Default)]
struct Data {
    t: &'static [(&'static str, &'static str)],
    lang: &'static str,
    id: String,
    csrf: String,
    app: String,
    app_host: String,
    verified: bool,
    redirect_host: String,
    loopback_only: bool,
    server: String,
    error: String,
    typed: String,
    progress: bool,
    state: String,
    continue_url: String,
    message: String,
}

impl Data {
    fn t(&self, k: &str) -> &'static str {
        self.t.iter().find(|(key, _)| *key == k).map(|(_, v)| *v).unwrap_or("")
    }

    /// `{{f (index .T k) arg}}`, escaped.
    fn f(&self, k: &str, arg: &str) -> String {
        esc(&self.t(k).replacen("%s", arg, 1))
    }

    fn te(&self, k: &str) -> String {
        esc(self.t(k))
    }
}

/// html/template's escaper for text and quoted attributes.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '"' => out.push_str("&#34;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '+' => out.push_str("&#43;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// html/template's URL attribute: filtered, normalised, then escaped.
fn esc_url(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    if let Some(i) = s.find(':')
        && !s[..i].contains('/')
        && !(lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("mailto:"))
    {
        return "#ZgotmplZ".into();
    }
    let b = s.as_bytes();
    let mut out = String::new();
    for (i, &c) in b.iter().enumerate() {
        let keep = match c {
            b'!' | b'#' | b'$' | b'&' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' | b'[' | b']' => {
                true
            }
            b'-' | b'.' | b'_' | b'~' => true,
            b'%' => i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit(),
            c => c.is_ascii_alphanumeric(),
        };
        if keep {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02x}"));
        }
    }
    esc(&out)
}

/// `strings_`: the page's language, from Accept-Language.
fn language(r: &Req) -> (&'static str, &'static [(&'static str, &'static str)]) {
    for part in r.header("accept-language").split(',') {
        let tag = part.split(';').next().unwrap_or("").trim().to_lowercase();
        if tag.starts_with("zh") {
            return ("zh", ZH_TEXT);
        }
        if tag.starts_with("en") {
            return ("en", EN_TEXT);
        }
    }
    ("en", EN_TEXT)
}

fn head(d: &Data) -> String {
    PAGE_HEAD.replacen("{{.Lang}}", &esc(d.lang), 1)
}

fn consent_page(d: &Data) -> String {
    let mut s = head(d);
    s.push('\n');
    if !d.progress {
        s += &format!("\n<h1>{}</h1>\n", d.f("title", &d.app));
        if d.verified {
            s += &format!("<p class=\"muted\">✓ {}", d.te("verified"));
            if !d.app_host.is_empty() {
                s += &format!(" · {}", esc(&d.app_host));
            }
            s += "</p>\n";
        } else {
            s += &format!("<p class=\"warn\">{}</p>", d.f("unverified", &d.redirect_host));
        }
        s += &format!("\n<p class=\"muted\">{}</p>\n", d.f("returns", &d.redirect_host));
        if d.loopback_only {
            s += &format!("<p class=\"warn\">{}</p>", d.te("loopback"));
        }
        s += &format!("\n<p>{}</p>\n", d.te("login"));
        s += &format!("<ul><li>{}</li><li>{}</li></ul>\n", d.te("can1"), d.te("can2"));
        s += &format!("<p class=\"muted\">{}</p>\n", d.f("custodian", &d.server));
        s += &format!(
            "<form method=\"post\" action=\"/oauth/consent\"><input type=\"hidden\" name=\"id\" value=\"{}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\">\n",
            esc(&d.id),
            esc(&d.csrf)
        );
        s += &format!(
            "<label>{}<input name=\"account\" autocomplete=\"username\" value=\"{}\"></label>\n",
            d.te("account"),
            esc(&d.typed)
        );
        s += &format!(
            "<label>{}<input name=\"password\" type=\"password\" autocomplete=\"current-password\"></label>\n",
            d.te("password")
        );
        if !d.error.is_empty() {
            s += &format!("<p class=\"warn\">{}</p>", esc(&d.error));
        }
        s += &format!(
            "\n<div class=\"row\"><button name=\"action\" value=\"cancel\">{}</button><button class=\"primary\" name=\"action\" value=\"connect\">{}</button></div></form>\n",
            d.te("cancel"),
            d.te("connect")
        );
        s += &format!("<div class=\"kv\"><span>{}</span><span>{}</span></div>\n", d.te("server"), esc(&d.server));
    } else if d.state == "active" {
        s += &format!("\n<h1>{}</h1><p>{}</p>\n", d.te("connected"), d.f("connectedBody", &d.app));
        s += &format!(
            "<div class=\"row\"><a class=\"btn primary\" id=\"go\" href=\"{}\">{}</a></div>\n",
            esc_url(&d.continue_url),
            d.f("continue", &d.app)
        );
        s += "<script>setTimeout(function(){location.href=document.getElementById(\"go\").href},800)</script>\n";
    } else {
        s += &format!("\n<h1>{}</h1><p>{}</p>\n", d.te("ended"), esc(&d.message));
    }
    s += PAGE_FOOT;
    s
}

fn error_page_html(d: &Data) -> String {
    format!("{}\n<h1>{}</h1><p>{}</p>{PAGE_FOOT}", head(d), d.te("errorTitle"), esc(&d.message))
}

/// `render`.
fn render(status: StatusCode, html: String, before: HeaderMap) -> Resp {
    let mut r = Response::new(Full::new(bytes::Bytes::from(html)));
    *r.status_mut() = status;
    *r.headers_mut() = before;
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    r
}

/// `loginRefusal`: the page's text for why the account and password did
/// not connect the app, "" for any other error.
pub(crate) fn login_refusal(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::PermissionDenied => "wrong",
        ErrorCode::ResourceExhausted => "locked",
        ErrorCode::FailedPrecondition => "off",
        _ => "",
    }
}

fn hmac_equal(a: &str, b: &str) -> bool {
    !a.is_empty() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// Why a connection was not made.
pub(crate) enum ConnectFailure {
    TooMany,
    Relay(RelayError),
    Other(String),
}

impl Gateway {
    /// `errorPage`: a problem shown in the browser; it never redirects.
    pub(crate) fn error_page(&self, r: &Req, status: StatusCode, msg: &str) -> Resp {
        let (lang, t) = language(r);
        let mut msg = msg.to_string();
        if lang == "zh"
            && let Some((_, zh)) = ZH_ERRORS.iter().find(|(en, _)| *en == msg)
        {
            msg = zh.to_string();
        }
        let d = Data { t, lang, message: msg, ..Default::default() };
        render(status, error_page_html(&d), HeaderMap::new())
    }

    /// `authorization`: the browser's authorization, checking that this
    /// browser started it.
    async fn authorization(&self, r: &Req, id: &str) -> Result<Authorization, &'static str> {
        if id.is_empty() {
            return Err("missing");
        }
        if r.cookie(self.authz_cookie()).as_deref() != Some(id) {
            return Err("browser");
        }
        match self.db.get_authorization(&hash_secret("authz", id)) {
            Ok(Some(a)) if self.now() <= a.expires_at => Ok(a),
            _ => Err("expired"),
        }
    }

    fn page_data(&self, r: &Req, id: &str, c: &Client, a: &Authorization) -> Data {
        let (lang, t) = language(r);
        let mut d = Data {
            t,
            lang,
            id: id.into(),
            csrf: self.csrf_token(id),
            app: c.name.clone(),
            verified: c.verified,
            loopback_only: crate::clients::loopback_only(c),
            server: self.issuer.host.clone(),
            ..Default::default()
        };
        if c.source == "cimd"
            && let Some(u) = Url::parse(&c.id)
        {
            d.app_host = u.hostname();
        }
        if let Some(u) = Url::parse(&a.redirect_uri) {
            d.redirect_host = u.host;
        }
        d
    }

    /// `handleConsentPage`.
    pub(crate) async fn handle_consent_page(self: &Arc<Self>, r: &Req) -> Resp {
        let q = r.query();
        let id = get(&q, "id");
        let a = match self.authorization(r, id).await {
            Ok(a) => a,
            Err(why) => {
                let msg = match why {
                    "missing" => "This page needs the link the app opened.",
                    "browser" => "Open the connection from the app again, in this browser.",
                    _ => "This connection request has expired. Connect from the app again.",
                };
                return self.error_page(r, StatusCode::BAD_REQUEST, msg);
            }
        };
        if !a.account_id.is_empty() && a.account_id != OWNER_ACCOUNT {
            return self.error_page(
                r,
                StatusCode::FORBIDDEN,
                "This connection request belongs to another account. Connect from the app again.",
            );
        }
        let c = match self.client(&a.client_id).await {
            Ok(Some(c)) => c,
            _ => {
                return self.error_page(
                    r,
                    StatusCode::BAD_REQUEST,
                    "The app could not be identified. Connect from the app again.",
                );
            }
        };
        let mut d = self.page_data(r, id, &c, &a);
        if !a.connection_id.is_empty() {
            let conn = match self.db.get_connection(&a.connection_id) {
                Ok(Some(conn)) => conn,
                _ => {
                    return self.error_page(
                        r,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Something went wrong. Connect from the app again.",
                    );
                }
            };
            d.progress = true;
            d.message = crate::connections::status_next(&conn);
            d.state = conn.state;
            d.continue_url = format!("/oauth/consent/continue?id={}", gourl::query_escape(id));
        }
        render(StatusCode::OK, consent_page(&d), HeaderMap::new())
    }

    /// `handleConsentAction`: Connect and Cancel.
    pub(crate) async fn handle_consent_action(self: &Arc<Self>, r: &Req) -> Resp {
        let origin = r.header("origin");
        if !origin.is_empty() && origin != "null" && origin != format!("{}://{}", self.issuer.scheme, self.issuer.host)
        {
            return self.error_page(r, StatusCode::FORBIDDEN, "This request came from another site.");
        }
        let (f, bad) = r.post_form();
        if bad {
            return self.error_page(r, StatusCode::BAD_REQUEST, "Bad request.");
        }
        let id = get(&f, "id");
        if id.is_empty() || !hmac_equal(get(&f, "csrf"), &self.csrf_token(id)) {
            return self.error_page(
                r,
                StatusCode::BAD_REQUEST,
                "This connection request has expired. Connect from the app again.",
            );
        }
        let _l = self.conn_lock(&format!("authz:{id}")).await;
        let Ok(mut a) = self.authorization(r, id).await else {
            return self.error_page(
                r,
                StatusCode::BAD_REQUEST,
                "This connection request has expired. Connect from the app again.",
            );
        };
        if !a.account_id.is_empty() && a.account_id != OWNER_ACCOUNT {
            return self.error_page(r, StatusCode::FORBIDDEN, "Sign in again, then connect from the app again.");
        }
        match get(&f, "action") {
            "cancel" => {
                self.consume(&mut a);
                return redirect_with(
                    r,
                    &a.redirect_uri,
                    &[
                        ("error", "access_denied"),
                        ("error_description", "the person cancelled"),
                        ("state", &a.state),
                        ("iss", &self.issuer_str),
                    ],
                    HeaderMap::new(),
                );
            }
            "connect" if a.connection_id.is_empty() => {
                let c = match self.client(&a.client_id).await {
                    Ok(Some(c)) => c,
                    _ => {
                        return self.error_page(
                            r,
                            StatusCode::BAD_REQUEST,
                            "The app could not be identified. Connect from the app again.",
                        );
                    }
                };
                let conn = match self
                    .create_connection(&c, r.user_agent(), get(&f, "account"), get(&f, "password"))
                    .await
                {
                    Ok(conn) => conn,
                    Err(ConnectFailure::TooMany) => {
                        return self.error_page(
                            r,
                            StatusCode::CONFLICT,
                            "You have connected as many apps as Aide allows. Disconnect one in Aide, then connect again.",
                        );
                    }
                    Err(ConnectFailure::Relay(e)) if !login_refusal(e.code).is_empty() => {
                        let mut d = self.page_data(r, id, &c, &a);
                        d.error = d.t(login_refusal(e.code)).to_string();
                        d.typed = get(&f, "account").to_string();
                        return render(StatusCode::UNAUTHORIZED, consent_page(&d), HeaderMap::new());
                    }
                    Err(e) => {
                        let msg = match e {
                            ConnectFailure::Relay(e) => e.message,
                            ConnectFailure::Other(e) => e,
                            ConnectFailure::TooMany => String::new(),
                        };
                        self.error("mcp: create connection", &[("err", msg)]);
                        return self.error_page(
                            r,
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Something went wrong. Connect from the app again.",
                        );
                    }
                };
                a.account_id = OWNER_ACCOUNT.into();
                a.connection_id = conn.id;
                if self.db.put_authorization(&a).is_err() {
                    return self.error_page(
                        r,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Something went wrong. Connect from the app again.",
                    );
                }
            }
            _ => {}
        }
        web::redirect(r, &format!("/oauth/consent?id={}", gourl::query_escape(id)), StatusCode::SEE_OTHER)
    }

    /// `handleConsentContinue`: the browser goes back to the app with a code.
    pub(crate) async fn handle_consent_continue(self: &Arc<Self>, r: &Req) -> Resp {
        let q = r.query();
        let id = get(&q, "id");
        let expired = "This connection request has expired. Connect from the app again.";
        if id.is_empty() {
            return self.error_page(r, StatusCode::BAD_REQUEST, expired);
        }
        let _l = self.conn_lock(&format!("authz:{id}")).await;
        let mut a = match self.authorization(r, id).await {
            Ok(a) if !a.connection_id.is_empty() => a,
            _ => return self.error_page(r, StatusCode::BAD_REQUEST, expired),
        };
        if a.account_id != OWNER_ACCOUNT {
            return self.error_page(r, StatusCode::FORBIDDEN, "Sign in again, then connect from the app again.");
        }
        let code = random_token(32);
        let now = self.now();
        let c = Code {
            hash: hash_secret("code", &code),
            connection_id: a.connection_id.clone(),
            client_id: a.client_id.clone(),
            redirect_uri: a.redirect_uri.clone(),
            code_challenge: a.code_challenge.clone(),
            resource: a.resource.clone(),
            expires_at: now + CODE_TTL,
            used_at: 0,
        };
        if self.db.put_code(&c).is_err() {
            return self.error_page(
                r,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong. Connect from the app again.",
            );
        }
        self.consume(&mut a);
        let mut h = HeaderMap::new();
        h.append(
            header::SET_COOKIE,
            Cookie {
                name: self.authz_cookie(),
                value: "",
                path: "/",
                max_age: -1,
                http_only: true,
                secure: self.secure_cookies(),
                same_site_lax: false,
            }
            .header(),
        );
        redirect_with(r, &a.redirect_uri, &[("code", &code), ("state", &a.state), ("iss", &self.issuer_str)], h)
    }

    /// `consume`: an authorization gives one code, or one refusal.
    fn consume(&self, a: &mut Authorization) {
        a.expires_at = self.now() - 1000;
        let _ = self.db.put_authorization(a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_as_html_template() {
        assert_eq!(esc("a<b>&\"'+\0"), "a&lt;b&gt;&amp;&#34;&#39;&#43;\u{fffd}");
        assert_eq!(esc_url("/oauth/consent/continue?id=a b&c"), "/oauth/consent/continue?id=a%20b&amp;c");
        assert_eq!(esc_url("javascript:alert(1)"), "#ZgotmplZ");
        assert_eq!(esc_url("é"), "%c3%a9");
    }
}
