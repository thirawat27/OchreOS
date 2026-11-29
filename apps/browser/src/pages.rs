//! Pages the Browser writes itself: the start page, and what is shown when
//! a page cannot be loaded. Built on the UI thread (they use `tr`).

use alloc::format;
use alloc::string::{String, ToString};

use ui::tr;

use crate::net::{FetchError, FetchOutcome, Security, esc};

/// Address of the start page.
pub const HOME: &str = "about:home";

/// A document ready to show: the final URL, its HTML and how it was loaded.
pub struct Doc {
    pub url: String,
    pub html: String,
    pub sec: Security,
}

pub fn home_page() -> String {
    format!(
        "<title>{}</title><h1>Ochre Browser</h1><p>{}</p><h2>{}</h2><ul>\
<li><a href=\"https://example.com/\">example.com</a></li>\
<li><a href=\"http://info.cern.ch/\">info.cern.ch — {}</a></li>\
<li><a href=\"http://neverssl.com/\">neverssl.com</a></li>\
<li><a href=\"http://10.0.2.2:8000/\">10.0.2.2:8000 ({})</a></li>\
<li><a href=\"https://10.0.2.2:8443/\">https://10.0.2.2:8443 ({})</a></li></ul>\
<h2>{}</h2><p>{}</p><blockquote>{}</blockquote><hr><p><b>Ochre OS</b> · {}</p>",
        tr("New tab"),
        tr("A fast, text-first web browser. Type an address above and press Enter."),
        tr("Try these"),
        tr("the first website"),
        tr("QEMU host"),
        tr("QEMU host, secure"),
        tr("Tips"),
        tr(
            "Secure (HTTPS) sites show a lock in the address bar. To trust a private certificate authority, copy its .pem file to /home/certs. Alt+Left goes back, F5 reloads, Ctrl+L focuses the address bar."
        ),
        "สวัสดีครับ ยินดีต้อนรับสู่เบราว์เซอร์ของ Ochre ข้อความภาษาไทยจะตัดคำตามพจนานุกรมโดยอัตโนมัติ",
        abi::VERSION
    )
}

pub fn error_page(url: &str, msg: &str) -> String {
    format!(
        "<title>{}</title><h1>{}</h1><p>{}</p><pre>{}</pre><p><a href=\"about:home\">{}</a></p>",
        tr("Cannot open page"),
        tr("This page can't be reached"),
        msg,
        esc(url),
        tr("Go to the start page")
    )
}

/// The warning shown instead of a site whose certificate failed verification.
pub fn cert_error_page(url: &str, kind: rt::net::TlsErrorKind, detail: &str) -> String {
    use rt::net::TlsErrorKind as K;
    let why = match kind {
        K::CertUntrusted => tr("The certificate is not trusted: it was not issued by a certificate authority this computer trusts (it may be self-signed)."),
        K::CertExpired => tr("The certificate has expired."),
        K::CertNotYetValid => tr("The certificate is not valid yet. Check that the date and time are correct."),
        K::CertNameMismatch => tr("The certificate was issued for a different site (name mismatch)."),
        K::NoClock => tr("The system clock is not set, so the certificate cannot be checked."),
        _ => tr("The certificate is invalid."),
    };
    // Only an unknown issuer can be fixed by trusting another authority.
    let hint = if kind == K::CertUntrusted {
        format!(
            "<p>{}</p>",
            tr("If this is your own server with a private certificate authority, copy the authority's certificate (.pem) to /home/certs and reload.")
        )
    } else {
        String::new()
    };
    format!(
        "<title>{}</title><h1>{}</h1><p><b>{}</b></p><p>{}</p><pre>{}\n{}</pre>{}<p><a href=\"about:home\">{}</a></p>",
        tr("Not secure"),
        tr("Your connection is not secure"),
        why,
        tr("Someone may be trying to impersonate the site, so Ochre did not load it."),
        esc(url),
        esc(detail),
        hint,
        tr("Go to the start page")
    )
}

/// The start page as a document.
pub fn home() -> Doc {
    Doc { url: HOME.to_string(), html: home_page(), sec: Security::Local }
}

fn log_loaded(url: &str, sec: Security) {
    match sec {
        Security::Secure(i) => rt::println!("browser: loaded {} (secure, {}, {})", url, i.version, i.suite),
        Security::Local => {}
        _ => rt::println!("browser: loaded {} (not secure)", url),
    }
}

/// What to show for a fetch: the page, or a page explaining the failure.
pub fn from_outcome(o: FetchOutcome) -> Doc {
    match o {
        FetchOutcome::Page { url, mut html, sec, google_fallback } => {
            if google_fallback {
                let note = format!(
                    "<p><i>{}</i></p>",
                    esc(&tr("Google search needs JavaScript, which this browser does not run. These results are from DuckDuckGo."))
                );
                html.insert_str(0, &note);
            }
            log_loaded(&url, sec);
            Doc { url, html, sec }
        }
        FetchOutcome::CertError { url, kind, detail } => {
            let html = cert_error_page(&url, kind, &detail);
            Doc { url, html, sec: Security::Broken }
        }
        FetchOutcome::Failed { url, error, sec } => {
            // An error status still came from the server: it loaded.
            if let FetchError::Status(_) = error {
                log_loaded(&url, sec);
            }
            let msg = match error {
                FetchError::Incompatible(d) => {
                    format!("{} ({})", tr("A secure connection could not be set up: the server does not support a compatible protocol version or cipher."), d)
                }
                FetchError::Tls(d) => format!("{} ({})", tr("The secure connection failed."), d),
                FetchError::BadUrl => tr("The address is not valid."),
                FetchError::TooManyRedirects => tr("Too many redirects."),
                FetchError::NoNetwork => tr("No network connection."),
                FetchError::TimedOut => tr("The connection timed out."),
                FetchError::Refused => tr("The server refused the connection."),
                FetchError::Net(x) => format!("{} ({})", tr("Network error"), abi::err::name(x)),
                FetchError::Status(s) => format!("HTTP {}", s),
                FetchError::File(e) => abi::err::name(e).to_string(),
                FetchError::Other(d) => d,
            };
            let html = error_page(&url, &esc(&msg));
            Doc { url, html, sec }
        }
    }
}
