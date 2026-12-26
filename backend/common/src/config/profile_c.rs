//! What Profile C, plain HTTP on trusted networks, allows
//! (design/deployment.md).

use std::net::{IpAddr, Ipv4Addr};

use url::Host;

use super::{ConfigError, PublicUrl};

/// Whether Profile C takes a connection from `peer`: only loopback, private,
/// link-local and Tailscale addresses.
#[must_use]
pub fn is_trusted_peer(peer: IpAddr) -> bool {
    match peer.to_canonical() {
        IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || is_tailscale(ip)
        }
        // `api` listens on IPv4 only.
        IpAddr::V6(_) => false,
    }
}

/// `100.64.0.0/10`, the range Tailscale gives its machines addresses from.
fn is_tailscale(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    first == 100 && (64..128).contains(&second)
}

/// Refuses what would weaken Profile C, and `lan_url` outside it.
pub(super) fn check(
    public_url: &PublicUrl,
    lan_url: Option<&PublicUrl>,
    trusted_proxies: &[IpAddr],
) -> Result<(), ConfigError> {
    if !public_url.is_profile_c() {
        return match lan_url {
            None => Ok(()),
            Some(_) => Err(ConfigError::invalid(
                "lan_url",
                format!(
                    "needs public_url to be an http:// address of the network, not {:?}: \
                     change public_url, or remove lan_url",
                    public_url.as_str()
                ),
            )),
        };
    }
    check_host("public_url", public_url)?;
    if let Some(lan_url) = lan_url {
        if lan_url.is_https() {
            return Err(ConfigError::invalid(
                "lan_url",
                format!(
                    "must start with http://, got {:?}; an https:// address goes in public_url, without lan_url",
                    lan_url.as_str()
                ),
            ));
        }
        check_host("lan_url", lan_url)?;
        if lan_url == public_url {
            return Err(ConfigError::invalid(
                "lan_url",
                "must differ from public_url: remove it if Kura has one address",
            ));
        }
    }
    if !trusted_proxies.is_empty() {
        return Err(ConfigError::invalid(
            "trusted_proxies",
            "must be empty when public_url is http://: remove it, or set public_url to the https:// address of the proxy",
        ));
    }
    Ok(())
}

fn check_host(key: &str, url: &PublicUrl) -> Result<(), ConfigError> {
    let allowed = match url.host() {
        Host::Ipv4(ip) => ip.is_private() || is_tailscale(*ip),
        Host::Ipv6(_) => false,
        Host::Domain(name) => match name.strip_suffix(".local") {
            Some(labels) => labels.split('.').all(|label| !label.is_empty()),
            None => !name.contains('.') && name != "localhost",
        },
    };
    if allowed {
        Ok(())
    } else {
        Err(ConfigError::invalid(
            key,
            format!(
                "over http:// the host must be a private or Tailscale IPv4 (http://192.168.1.10:8080), \
                 a name without dots (http://kura:8080) or a .local name, got {:?}; \
                 any other host needs https://, from a reverse proxy",
                url.as_str()
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_trusted_networks_are_taken_to_their_edges() {
        for (first, last, before, after) in [
            (
                "127.0.0.0",
                "127.255.255.255",
                "126.255.255.255",
                "128.0.0.0",
            ),
            ("10.0.0.0", "10.255.255.255", "9.255.255.255", "11.0.0.0"),
            (
                "172.16.0.0",
                "172.31.255.255",
                "172.15.255.255",
                "172.32.0.0",
            ),
            (
                "192.168.0.0",
                "192.168.255.255",
                "192.167.255.255",
                "192.169.0.0",
            ),
            (
                "169.254.0.0",
                "169.254.255.255",
                "169.253.255.255",
                "169.255.0.0",
            ),
            (
                "100.64.0.0",
                "100.127.255.255",
                "100.63.255.255",
                "100.128.0.0",
            ),
        ] {
            let taken = |text: &str| is_trusted_peer(text.parse().expect("an address"));
            assert!(taken(first), "{first}");
            assert!(taken(last), "{last}");
            assert!(!taken(before), "{before}");
            assert!(!taken(after), "{after}");
        }
        for (peer, trusted) in [
            ("0.0.0.0", false),
            ("8.8.8.8", false),
            ("::ffff:192.168.1.10", true),
            ("::ffff:8.8.8.8", false),
            ("2001:db8::1", false),
        ] {
            let ip = peer.parse().expect("an address");
            assert_eq!(is_trusted_peer(ip), trusted, "{peer}");
        }
    }
}
