//! The few HTML pages people see while signing in.

use axum::response::{Html, IntoResponse, Response};
use http::{HeaderValue, StatusCode, header};

use super::{
    random_id,
    redirect::{self, Client},
    store::SignIn,
};

const STYLE: &str = "\
:root{color-scheme:light dark}\
body{font:16px/1.5 system-ui,sans-serif;max-width:26rem;margin:15vh auto;padding:0 1.5rem}\
h1{font-size:1.4rem}\
.warning{border-left:3px solid #d97706;padding-left:.75rem}\
.error{border-left:3px solid #dc2626;padding-left:.75rem}\
.actions{display:flex;gap:.75rem;margin-top:1.5rem}\
button{font:inherit;padding:.6rem 1.1rem;border:1px solid #8886;border-radius:.5rem;\
background:none;color:inherit;cursor:pointer}\
button.primary{background:#e5a00d;border-color:#e5a00d;color:#000}\
.field{display:block;margin-top:1rem}\
.field input{display:block;width:100%;box-sizing:border-box;margin-top:.3rem;\
font:inherit;padding:.55rem .65rem;border:1px solid #8886;border-radius:.5rem;\
background:none;color:inherit}\
.or{margin:1.25rem 0 0;text-align:center}";

/// The consent page with no error, shown when a sign-in starts.
pub fn consent(id: &str, sign_in: &SignIn) -> Response {
    consent_page(id, sign_in, StatusCode::OK, None, None)
}

/// The consent page again after a failed password try: an error above the
/// forms and the email filled back in. The password is never shown again.
pub fn consent_error(
    id: &str,
    sign_in: &SignIn,
    status: StatusCode,
    message: &str,
    email: Option<&str>,
) -> Response {
    consent_page(id, sign_in, status, Some(message), email)
}

fn consent_page(
    id: &str,
    sign_in: &SignIn,
    status: StatusCode,
    error: Option<&str>,
    email: Option<&str>,
) -> Response {
    let uri = &sign_in.client.redirect_uri;
    let origin = redirect::origin(uri);
    let (client, warning) = match sign_in.client.app {
        Client::Known(name) => (name, ""),
        Client::Loopback => (
            "An app on this computer",
            "<p class=\"warning\">Only continue if you just started this yourself, \
             for example from Claude Code. Any app on this computer could be asking.</p>",
        ),
        Client::Listed => (
            "An app this server's owner allows",
            "<p class=\"warning\">Only continue if you just started this yourself and \
             recognize the address above.</p>",
        ),
    };
    let error = error
        .map(|message| format!("<p class=\"error\" role=\"alert\">{}</p>", escape(message)))
        .unwrap_or_default();
    let email = email.map(escape).unwrap_or_default();

    // Each method is its own form, so an empty required field can never stop
    // Cancel, and Enter in the password fields submits only that form.
    let mut body = format!(
        "<h1>Connect to Seerr</h1>\
         <p><strong>{client}</strong> wants to use Seerr as you. It will be able to search, \
         make requests, and do anything else your Seerr account allows.</p>\
         <p>You'll sign in, then go back to <strong>{origin}</strong>.</p>\
         {warning}\
         {error}",
        origin = escape(origin),
    );
    if sign_in.methods.plex {
        body.push_str(&format!(
            "<form method=\"post\" action=\"/oauth/authorize\">\
             <input type=\"hidden\" name=\"id\" value=\"{id}\">\
             <input type=\"hidden\" name=\"form_token\" value=\"{form_token}\">\
             <div class=\"actions\">\
             <button class=\"primary\" name=\"action\" value=\"continue\">Continue with Plex</button>\
             </div></form>",
            id = escape(id),
            form_token = escape(&sign_in.form_token),
        ));
    }
    if sign_in.methods.password {
        // People with Plex could otherwise type their Plex password here.
        body.push_str(if sign_in.methods.plex {
            "<p class=\"or\">or use your Seerr account</p>"
        } else {
            "<p>Use your Seerr account.</p>"
        });
        body.push_str(&format!(
            "<form method=\"post\" action=\"/oauth/authorize\">\
             <input type=\"hidden\" name=\"id\" value=\"{id}\">\
             <input type=\"hidden\" name=\"form_token\" value=\"{form_token}\">\
             <label class=\"field\">Email address\
             <input type=\"text\" name=\"email\" value=\"{email}\" inputmode=\"email\" \
             autocomplete=\"username\" autocapitalize=\"none\" spellcheck=\"false\" required></label>\
             <label class=\"field\">Password\
             <input type=\"password\" name=\"password\" autocomplete=\"current-password\" \
             required></label>\
             <div class=\"actions\">\
             <button class=\"primary\" type=\"submit\" name=\"action\" value=\"password\">Sign in</button>\
             </div></form>",
            id = escape(id),
            form_token = escape(&sign_in.form_token),
            email = email,
        ));
    }
    // Cancel is always present and in its own form, so it works with the
    // email and password fields empty.
    body.push_str(&format!(
        "<form method=\"post\" action=\"/oauth/authorize\">\
         <input type=\"hidden\" name=\"id\" value=\"{id}\">\
         <input type=\"hidden\" name=\"form_token\" value=\"{form_token}\">\
         <div class=\"actions\">\
         <button name=\"action\" value=\"cancel\">Cancel</button>\
         </div></form>",
        id = escape(id),
        form_token = escape(&sign_in.form_token),
    ));

    // Browsers apply form-action to redirects too, so it must list where the
    // forms lead: this server, the client's address, and Plex only when it is
    // offered.
    let mut form_action = format!("'self' {}", redirect::policy_source(uri));
    if sign_in.methods.plex {
        form_action.push_str(" https://app.plex.tv");
    }
    render(status, "Connect to Seerr", &body, &form_action)
}

pub fn message(status: StatusCode, title: &str, message: &str) -> Response {
    let body = format!("<h1>{}</h1><p>{}</p>", escape(title), escape(message));
    render(status, title, &body, "'none'")
}

fn render(status: StatusCode, title: &str, body: &str, form_action: &str) -> Response {
    let nonce = random_id();
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title><style nonce=\"{nonce}\">{STYLE}</style></head>\
         <body>{body}</body></html>",
        escape(title)
    );
    let policy = format!(
        "default-src 'none'; style-src 'nonce-{nonce}'; form-action {form_action}; \
         frame-ancestors 'none'; base-uri 'none'"
    );
    let mut response = (status, Html(html)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::try_from(policy).expect("policy is ASCII"),
    );
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
