//! The client's address: the peer, or, when the peer is a trusted proxy, the
//! nearest address in `X-Forwarded-For` that is not one (read right to left),
//! so a client cannot claim another IP by sending the header itself.

use std::net::{IpAddr, SocketAddr};

/// The resolved client address, stored in each request's extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientIp(pub IpAddr);

/// Resolves the client address from the TCP peer and the `X-Forwarded-For`
/// header values in order (`None` for a value that is not text). The walk goes
/// right to left without collecting the hops; a value that is not text or an
/// entry that does not parse stops it at the last trusted hop.
#[must_use]
pub fn resolve<'a, I>(peer: IpAddr, forwarded_for: I, trusted_proxies: &[IpAddr]) -> IpAddr
where
    I: IntoIterator<Item = Option<&'a str>>,
    I::IntoIter: DoubleEndedIterator,
{
    let trusted = |ip: &IpAddr| trusted_proxies.iter().any(|t| t.to_canonical() == *ip);
    let mut client = peer.to_canonical();
    if !trusted(&client) {
        return client;
    }
    for value in forwarded_for.into_iter().rev() {
        let Some(value) = value else {
            return client;
        };
        for hop in value.rsplit(',') {
            let Some(ip) = parse_hop(hop.trim()) else {
                return client;
            };
            client = ip.to_canonical();
            if !trusted(&client) {
                return client;
            }
        }
    }
    client
}

/// An address, with or without a port (`1.2.3.4`, `1.2.3.4:80`, `[::1]:80`).
fn parse_hop(hop: &str) -> Option<IpAddr> {
    hop.parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|address| address.ip()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("valid address")
    }

    #[test]
    fn the_peer_is_the_client_without_a_trusted_proxy() {
        let client = resolve(ip("203.0.113.9"), [Some("1.2.3.4")], &[ip("10.0.0.1")]);
        assert_eq!(
            client,
            ip("203.0.113.9"),
            "the header from a client is ignored"
        );
        assert_eq!(
            resolve(ip("10.0.0.1"), [None::<&str>; 0], &[]),
            ip("10.0.0.1")
        );
    }

    #[test]
    fn behind_proxies_the_nearest_untrusted_address_wins() {
        let proxies = [ip("10.0.0.1"), ip("100.64.0.5")];
        // The client sent a forged first entry; the proxies appended the real ones.
        let client = resolve(
            ip("10.0.0.1"),
            [Some("6.6.6.6, 198.51.100.7"), Some("100.64.0.5")],
            &proxies,
        );
        assert_eq!(client, ip("198.51.100.7"));
    }

    #[test]
    fn only_trusted_hops_leave_the_leftmost() {
        let proxies = [ip("10.0.0.1"), ip("10.0.0.2")];
        assert_eq!(
            resolve(ip("10.0.0.1"), [Some("10.0.0.2")], &proxies),
            ip("10.0.0.2")
        );
        assert_eq!(
            resolve(ip("10.0.0.1"), [None::<&str>; 0], &proxies),
            ip("10.0.0.1")
        );
    }

    #[test]
    fn garbage_stops_at_the_last_trusted_hop() {
        let proxies = [ip("10.0.0.1")];
        assert_eq!(
            resolve(ip("10.0.0.1"), [Some("unknown")], &proxies),
            ip("10.0.0.1")
        );
        assert_eq!(
            resolve(ip("10.0.0.1"), [Some("203.0.113.1:4711")], &proxies),
            ip("203.0.113.1")
        );
        assert_eq!(
            resolve(ip("10.0.0.1"), [Some("[2001:db8::1]:443")], &proxies),
            ip("2001:db8::1")
        );
    }

    #[test]
    fn a_value_that_is_not_text_stops_the_walk() {
        // A forged first header, then one that is not text, then the proxy's.
        let proxies = [ip("10.0.0.1")];
        let client = resolve(ip("10.0.0.1"), [Some("9.9.9.9"), None], &proxies);
        assert_eq!(client, ip("10.0.0.1"), "never the forged address");
    }

    #[test]
    fn mapped_ipv4_addresses_are_compared_as_ipv4() {
        let client = resolve(
            ip("::ffff:10.0.0.1"),
            [Some("203.0.113.1")],
            &[ip("10.0.0.1")],
        );
        assert_eq!(client, ip("203.0.113.1"));
    }
}
