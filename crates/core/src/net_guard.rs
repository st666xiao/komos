use std::net::{IpAddr, Ipv4Addr};

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let is_cgnat = o[0] == 100 && (o[1] & 0xc0) == 64; // 100.64.0.0/10
            let is_reserved = o[0] >= 240; // 240.0.0.0/4 + broadcast
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_documentation()
                || is_cgnat
                || matches!(o, [0, ..] | [192, 0, 0, _] | [192, 88, 99, _])
                || is_proxy_fake_ip(ip)
                || is_reserved
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let bytes = v6.octets();
            let embedded = match s {
                [0, 0, 0, 0, 0, 0 | 0xffff, ..] | [0x64, 0xff9b, 0, 0, 0, 0, ..] => {
                    Some([bytes[12], bytes[13], bytes[14], bytes[15]])
                }
                // RFC 6052 §2.2: /48 splits the IPv4 bytes around the reserved octet.
                [0x64, 0xff9b, 1, ..] => Some([bytes[6], bytes[7], bytes[9], bytes[10]]),
                [0x2002, ..] => Some([bytes[2], bytes[3], bytes[4], bytes[5]]),
                _ => None,
            };
            if let Some(octets) = embedded {
                return is_blocked_ip(Ipv4Addr::from(octets).into());
            }
            let is_ula = (s[0] & 0xfe00) == 0xfc00; // fc00::/7
            let is_link_local = (s[0] & 0xffc0) == 0xfe80; // fe80::/10
            let is_site_local = (s[0] & 0xffc0) == 0xfec0; // fec0::/10
            matches!(s, [0x2001, 0 | 0xdb8, ..] | [0x100, 0, 0, 0, ..])
                || v6.is_multicast()
                || is_ula
                || is_link_local
                || is_site_local
        }
    }
}

pub fn is_proxy_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 198 && (o[1] == 18 || o[1] == 19)
        }
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .is_some_and(|v4| is_proxy_fake_ip(IpAddr::V4(v4))),
    }
}

pub fn is_blocked_resolved_ip(ip: IpAddr, has_proxy: bool) -> bool {
    if has_proxy && is_proxy_fake_ip(ip) {
        return false;
    }
    is_blocked_ip(ip)
}

pub fn is_blocked_hostname(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h == "localhost.localdomain"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ipv4_uses_ipv4_rules() {
        for (blocked, allowed) in [
            ("::127.0.0.1", "::8.8.4.4"),
            ("::ffff:10.1.2.3", "::ffff:8.8.4.4"),
            ("64:ff9b::169.254.1.2", "64:ff9b::8.8.4.4"),
            ("64:ff9b:1:c000:0:100::", "64:ff9b:1:808:4:400::"),
            ("2002:c0a8:102::", "2002:808:404::"),
        ] {
            assert!(is_blocked_ip(blocked.parse().unwrap()), "{blocked}");
            assert!(!is_blocked_ip(allowed.parse().unwrap()), "{allowed}");
        }
    }

    #[test]
    fn reserved_prefixes_cover_first_and_last_addresses() {
        for (first, last, outside) in [
            ("0.0.0.0", "0.255.255.255", "1.0.0.0"),
            ("192.0.0.0", "192.0.0.255", "192.0.1.0"),
            ("192.88.99.0", "192.88.99.255", "192.88.100.0"),
            ("2001::", "2001:0:ffff:ffff:ffff:ffff:ffff:ffff", "2001:1::"),
            (
                "2001:db8::",
                "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
                "2001:db9::",
            ),
            ("100::", "100::ffff:ffff:ffff:ffff", "100:0:0:1::"),
        ] {
            assert!(is_blocked_ip(first.parse().unwrap()), "{first}");
            assert!(is_blocked_ip(last.parse().unwrap()), "{last}");
            assert!(!is_blocked_ip(outside.parse().unwrap()), "{outside}");
        }
    }

    #[test]
    fn proxy_exception_preserves_only_the_existing_fake_ip_forms() {
        for address in ["198.18.0.0", "198.19.255.255", "::ffff:198.18.1.2"] {
            let ip = address.parse().unwrap();
            assert!(is_proxy_fake_ip(ip), "{address}");
            assert!(is_blocked_ip(ip), "{address}");
            assert!(is_blocked_resolved_ip(ip, false), "{address}");
            assert!(!is_blocked_resolved_ip(ip, true), "{address}");
        }
        for address in ["127.0.0.1", "64:ff9b::198.18.0.1", "2002:c612:1::"] {
            let ip = address.parse().unwrap();
            assert!(!is_proxy_fake_ip(ip), "{address}");
            assert!(is_blocked_resolved_ip(ip, true), "{address}");
        }
    }

    #[test]
    fn local_hostname_matching_preserves_case_and_trailing_dot_handling() {
        for host in [
            "LOCALHOST.",
            "app.localhost",
            "a.local.",
            "a.internal",
            "localhost.localdomain",
        ] {
            assert!(is_blocked_hostname(host), "{host}");
        }
        for host in ["site.test", "local.test", "localhost.example.test"] {
            assert!(!is_blocked_hostname(host), "{host}");
        }
    }
}
