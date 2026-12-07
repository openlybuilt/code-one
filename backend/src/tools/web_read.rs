//! Public HTTPS GETs only. Resolve once through a filtering resolver, including redirects.
use super::{Result, e};
use std::{
    net::IpAddr,
    time::{Duration, Instant},
};
use ureq::unversioned::{
    resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
    transport::{DefaultConnector, NextTimeout},
};
use url::Url;

pub(super) fn validate(raw: &str) -> Result<Url> {
    let u = Url::parse(raw).map_err(e)?;
    if raw.len() > 4096
        || u.scheme() != "https"
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some_and(|p| p != 443)
    {
        return Err("Use a public HTTPS URL without credentials or a custom port".into());
    }
    let host = u.host_str().unwrap_or_default().trim_matches(['[', ']']);
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.parse::<IpAddr>().is_ok_and(|ip| !public(ip))
    {
        return Err("Research tools cannot access local or private network addresses".into());
    }
    Ok(u)
}
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_documentation()
                && !(a == 0
                    || a == 10
                    || a == 127
                    || a >= 224
                    || a == 169 && b == 254
                    || a == 172 && (16..32).contains(&b)
                    || a == 192 && b == 168
                    || a == 100 && (64..128).contains(&b)
                    || a == 192 && b == 0 && c == 0
                    || a == 198 && (18..20).contains(&b))
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return public(IpAddr::V4(v4));
            }
            let s = ip.segments();
            s[0] & 0xe000 == 0x2000
                && s[0] != 0x2002
                && s[0] != 0x3fff
                && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8))
        }
    }
}
#[derive(Debug)]
struct PublicResolver;
impl Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> std::result::Result<ResolvedSocketAddrs, ureq::Error> {
        let addresses = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addresses.iter().any(|a| !public(a.ip())) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Research tools cannot access local or private network addresses",
            )));
        }
        Ok(addresses)
    }
}
pub(super) fn get(raw: &str) -> Result<(Url, String, String)> {
    let mut url = validate(raw)?;
    let deadline = Instant::now() + Duration::from_secs(25);
    for _ in 0..=4 {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("Web read timed out")?;
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(remaining))
            .build();
        let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), PublicResolver);
        let mut response = agent
            .get(url.as_str())
            .header("User-Agent", "CodeOne/0.1 (read-only research)")
            .call()
            .map_err(e)?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            let next = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("Redirect has no location")?;
            url = validate(url.join(next).map_err(e)?.as_str())?;
            continue;
        }
        if status != 200 {
            return Err(format!(
                "Web read returned HTTP {status} for {}",
                url.host_str().unwrap_or("website")
            ));
        }
        let content = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if !content.starts_with("text/") && !content.contains("json") && !content.contains("xml") {
            return Err(
                "This URL does not return a readable HTML, text, JSON, or XML document".into(),
            );
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_string()
            .map_err(e)?;
        return Ok((url, content, body));
    }
    Err("Web read exceeded the redirect limit".into())
}
pub(super) fn clipped(mut text: String) -> (String, bool) {
    let mut end = text.len().min(24 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < text.len();
    text.truncate(end);
    (text, truncated)
}
pub(super) fn html_text(body: &str) -> (String, String) {
    use scraper::{ElementRef, Html, Selector};
    let html = Html::parse_document(body);
    let title = html
        .select(&Selector::parse("title").expect("static selector"))
        .next()
        .map(|e| {
            e.text()
                .collect::<String>()
                .chars()
                .take(256)
                .collect::<String>()
        })
        .unwrap_or_default();
    let main = html
        .select(&Selector::parse("main, article").expect("static selector"))
        .next()
        .unwrap_or_else(|| html.root_element());
    let text = main
        .descendants()
        .filter_map(|node| {
            let text = node.value().as_text()?;
            let hidden = node.ancestors().filter_map(ElementRef::wrap).any(|e| {
                matches!(
                    e.value().name(),
                    "script" | "style" | "noscript" | "template" | "svg"
                )
            });
            (!hidden && !text.trim().is_empty()).then(|| text.trim().to_owned())
        })
        .collect::<Vec<_>>()
        .join("\n");
    (title, text)
}
