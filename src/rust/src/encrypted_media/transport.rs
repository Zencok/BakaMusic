use super::*;
use std::net::{IpAddr, SocketAddr};

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(|ip| private_ip(IpAddr::V4(ip)))
            .unwrap_or_else(|| {
                let first = ip.segments()[0];
                ip.is_loopback()
                    || ip.is_unspecified()
                    || first & 0xfe00 == 0xfc00
                    || first & 0xffc0 == 0xfe80
                    || first & 0xff00 == 0xff00
            }),
    }
}

fn permitted_dns_address(host: &str, ip: IpAddr) -> bool {
    if !private_ip(ip) {
        return true;
    }
    // System TUN DNS uses the benchmark range as synthetic addresses for
    // public hostnames. Keep the hostname (and TLS identity) in the request,
    // pin its resolved address, and let the system tunnel route it. Explicit
    // IP targets and all other private/reserved DNS answers remain forbidden.
    host.parse::<IpAddr>().is_err()
        && matches!(ip, IpAddr::V4(ip) if matches!(ip.octets(), [198, 18 | 19, _, _]))
}

pub(super) async fn validate_target(src: &str) -> Result<(reqwest::Url, Vec<SocketAddr>), String> {
    if src.len() > 8192 {
        return Err("Invalid target URL".into());
    }
    let url = reqwest::Url::parse(src).map_err(|_| "Invalid target URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Only HTTP(S) media targets without credentials are supported".into());
    }
    let host = url
        .host_str()
        .ok_or("Missing media host")?
        .trim_matches(['[', ']']);
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || [".localhost", ".local", ".internal"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
    {
        return Err("Private target is not allowed".into());
    }
    let port = url.port_or_known_default().ok_or("Invalid target port")?;
    let addresses: Vec<_> =
        tokio::time::timeout(STREAM_IO_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| "Media DNS timed out")?
            .map_err(|_| "Media DNS lookup failed")?
            .collect();
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|addr| !permitted_dns_address(host, addr.ip()))
    {
        return Err("Target resolves to a private address".into());
    }
    Ok((url, addresses))
}

pub(super) fn sanitize_headers(input: &HashMap<String, String>) -> Result<HeaderMap, String> {
    if input.len() > 64 || input.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > 65536 {
        return Err("Too many media headers".into());
    }
    let mut headers = HeaderMap::new();
    for (key, value) in input {
        if value.len() > 8192 || value.contains(['\r', '\n']) {
            return Err("Invalid media header".into());
        }
        let key = key.to_ascii_lowercase();
        if ![
            "accept",
            "authorization",
            "cache-control",
            "cookie",
            "if-range",
            "if-none-match",
            "origin",
            "referer",
            "user-agent",
        ]
        .contains(&key.as_str())
        {
            continue;
        }
        headers.insert(
            axum::http::HeaderName::from_bytes(key.as_bytes())
                .map_err(|_| "Invalid media header")?,
            HeaderValue::from_str(value).map_err(|_| "Invalid media header")?,
        );
    }
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    Ok(headers)
}

pub(super) async fn secure_request(
    src: &str,
    headers: HeaderMap,
    range: Option<&str>,
) -> Result<reqwest::Response, String> {
    secure_request_method(src, headers, range, reqwest::Method::GET).await
}

pub(super) async fn secure_request_method(
    src: &str,
    mut headers: HeaderMap,
    range: Option<&str>,
    method: reqwest::Method,
) -> Result<reqwest::Response, String> {
    let mut current = src.to_owned();
    for _ in 0..=5 {
        let (url, addresses) = validate_target(&current).await?;
        let host = url.host_str().unwrap().trim_matches(['[', ']']);
        // Resolve once, inspect every address, then pin exactly those addresses for this hop.
        // A fresh client also prevents pooled sockets from bypassing DNS validation.
        let client = stream_http_client_builder()
            .resolve_to_addrs(host, &addresses)
            .build()
            .map_err(|_| "Media HTTP client unavailable")?;
        let mut request = client
            .request(method.clone(), url.clone())
            .headers(headers.clone());
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        let response = send_stream_request(request, STREAM_IO_TIMEOUT).await?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("Invalid media redirect")?;
            let next = url.join(location).map_err(|_| "Invalid media redirect")?;
            if next.origin() != url.origin() {
                for name in ["authorization", "cookie", "origin", "referer"] {
                    headers.remove(name);
                }
            }
            current = next.to_string();
            continue;
        }
        if response
            .headers()
            .get(header::CONTENT_ENCODING)
            .is_some_and(|v| v != "identity")
        {
            return Err("Encoded media is unsupported".into());
        }
        return Ok(response);
    }
    Err("Too many media redirects".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_fake_ip_dns_is_scoped_to_hostnames() {
        for address in ["198.18.0.0", "198.18.1.8", "198.19.255.255"] {
            let ip = address.parse().unwrap();
            assert!(permitted_dns_address("media.example.com", ip));
            assert!(!permitted_dns_address(address, ip));
            assert!(!permitted_dns_address("::1", ip));
        }
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "192.0.0.1",
            "198.17.255.255",
            "198.20.0.0",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:198.18.1.8",
        ] {
            let ip = address.parse().unwrap();
            if address == "198.17.255.255" || address == "198.20.0.0" {
                assert!(permitted_dns_address("media.example.com", ip));
            } else {
                assert!(!permitted_dns_address("media.example.com", ip), "{address}");
            }
        }
        assert!(permitted_dns_address(
            "media.example.com",
            "8.8.8.8".parse().unwrap()
        ));
    }

    #[tokio::test]
    async fn private_and_non_http_targets_are_rejected() {
        for url in [
            "http://127.0.0.1/x",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://169.254.169.254/",
            "http://198.18.0.1/",
            "http://localhost./",
            "http://host.internal/",
            "file:///x",
            "https://user:password@example.com/",
        ] {
            assert!(validate_target(url).await.is_err(), "{url}");
        }
    }
    #[test]
    fn header_allowlist_and_bounds() {
        let headers = sanitize_headers(&HashMap::from([
            ("Host".into(), "secret".into()),
            ("Cookie".into(), "a=b".into()),
            ("Range".into(), "bytes=0-".into()),
        ]))
        .unwrap();
        assert!(!headers.contains_key("host"));
        assert!(!headers.contains_key("range"));
        assert_eq!(headers["cookie"], "a=b");
        assert!(sanitize_headers(&HashMap::from([("cookie".into(), "a\r\nb".into())])).is_err());
    }
}
