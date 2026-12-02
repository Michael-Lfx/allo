//! Which destination addresses may be contacted.
//!
//! IPv4 uses a deny list. IPv6 uses an allow list (global unicast
//! `2000::/3`) minus the ranges that embed IPv4 or are not routable.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::error::BlockReason;

/// Decides whether one resolved or literal address may be connected to.
pub trait IpPolicy: Send + Sync + fmt::Debug {
    /// # Errors
    ///
    /// Returns the reason the address is refused.
    fn check(&self, ip: IpAddr) -> Result<(), BlockReason>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Public,
    Private,
    FakeIp,
}

/// Default policy: public addresses only. `198.18.0.0/15` is refused with
/// [`BlockReason::FakeIpDetected`] so the UI can explain it.
#[derive(Debug, Clone, Copy, Default)]
pub struct StrictPublicIpPolicy;

impl IpPolicy for StrictPublicIpPolicy {
    fn check(&self, ip: IpAddr) -> Result<(), BlockReason> {
        match classify(ip) {
            Verdict::Public => Ok(()),
            Verdict::Private => Err(BlockReason::PrivateAddress),
            Verdict::FakeIp => Err(BlockReason::FakeIpDetected),
        }
    }
}

/// Like [`StrictPublicIpPolicy`] but accepts `198.18.0.0/15`, for users whose
/// TUN software maps every domain into that range.
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowFakeIpPolicy;

impl IpPolicy for AllowFakeIpPolicy {
    fn check(&self, ip: IpAddr) -> Result<(), BlockReason> {
        match classify(ip) {
            Verdict::Public | Verdict::FakeIp => Ok(()),
            Verdict::Private => Err(BlockReason::PrivateAddress),
        }
    }
}

/// Test-only: also accepts loopback so local fixtures can be reached.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowLoopbackIpPolicy;

#[cfg(any(test, feature = "test-support"))]
impl IpPolicy for AllowLoopbackIpPolicy {
    fn check(&self, ip: IpAddr) -> Result<(), BlockReason> {
        if ip.to_canonical().is_loopback() {
            return Ok(());
        }
        StrictPublicIpPolicy.check(ip)
    }
}

const fn classify(ip: IpAddr) -> Verdict {
    match ip.to_canonical() {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

const fn classify_v4(ip: Ipv4Addr) -> Verdict {
    let [a, b, c, _] = ip.octets();
    match (a, b, c) {
        (198, 18 | 19, _) => Verdict::FakeIp,
        (0 | 10 | 127 | 224..=255, _, _)
        | (100, 64..=127, _)
        | (169, 254, _)
        | (172, 16..=31, _)
        | (192, 0, 0 | 2)
        | (192, 88, 99)
        | (192, 168, _)
        | (198, 51, 100)
        | (203, 0, 113) => Verdict::Private,
        _ => Verdict::Public,
    }
}

const fn classify_v6(ip: Ipv6Addr) -> Verdict {
    let s = ip.segments();
    // Only global unicast 2000::/3 can be public.
    if s[0] & 0xE000 != 0x2000 {
        return Verdict::Private;
    }
    let excluded =
        // 2001:db8::/32 documentation, 2001::/32 Teredo (embeds IPv4).
        (s[0] == 0x2001 && (s[1] == 0x0db8 || s[1] == 0))
        // 2002::/16 6to4 (embeds IPv4).
        || s[0] == 0x2002
        // 3fff::/20 documentation.
        || (s[0] == 0x3fff && s[1] < 0x1000);
    if excluded {
        Verdict::Private
    } else {
        Verdict::Public
    }
}
