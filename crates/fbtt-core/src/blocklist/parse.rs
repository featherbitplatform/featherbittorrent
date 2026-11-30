//! The blocklist's lines, read into an engine filter: never fails, and counts what it could not use.
//!
//! One entry per line, the formats mixed freely:
//! - P2P (PeerGuardian): `name:1.2.3.4-1.2.3.255`, the range after the last colon for IPv4 (a name may
//!   carry colons of its own), after the first colon that leaves a range for IPv6;
//! - DAT (eMule `ipfilter.dat`): `1.2.3.4 - 1.2.3.255 , 100 , name`, where a level above 127 means "not
//!   blocked", so that line is skipped;
//! - a CIDR block (`1.2.3.0/24`, `2001:db8::/32`), a range (`a - b`) or a single address.
//!
//! IPv4 parts may carry leading zeros (`001.002.003.004`, as DAT files write them). `#` and `//` start a
//! comment line; blank lines are ignored. A line longer than [`MAX_LINE_BYTES`], not UTF-8, or not one of
//! the shapes above (a reversed range, `999.1.1.1`, garbage) is skipped and counted, never an error.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ops::RangeInclusive;

/// The longest line read, in bytes. A longer one is skipped and counted.
pub const MAX_LINE_BYTES: usize = 1024;

/// What a list's bytes came to: the filter, how many entries went into it and how many lines were not
/// entries.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    /// Every range the list blocks.
    pub filter: fbt::IpFilter,
    /// How many entries were blocked: lines, not the disjoint ranges the filter merges them into.
    pub ranges: usize,
    /// How many lines were not an entry (comments and blank lines are not counted).
    pub skipped: usize,
}

/// Reads `bytes` as a blocklist (already inflated), stopping at [`fbt::MAX_IP_FILTER_RANGES`] entries.
pub fn parse(bytes: &[u8]) -> Parsed {
    parse_capped(bytes, fbt::MAX_IP_FILTER_RANGES).0
}

/// [`parse`] with the cap given, and whether the list had more entries than the cap (the reading stopped
/// at the first entry past it, so `ranges` is never above `cap`).
pub(crate) fn parse_capped(bytes: &[u8], cap: usize) -> (Parsed, bool) {
    let _ = (bytes, cap);
    (Parsed::default(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    fn blocks(parsed: &Parsed, text: &str) -> bool {
        parsed.filter.is_blocked(ip(text))
    }

    #[test]
    fn parses_p2p_lines() {
        let parsed = parse(
            b"# a comment\n\
              // another\n\
              \n\
              Some Org:1.2.3.4-1.2.3.255\r\n\
              name:with:colons:10.0.0.1-10.0.0.9\n\
              Spaced Name: 5.6.7.8 - 5.6.7.9\n",
        );
        assert_eq!(parsed.ranges, 3, "{parsed:?}");
        assert_eq!(parsed.skipped, 0, "{parsed:?}");
        assert!(blocks(&parsed, "1.2.3.4"));
        assert!(blocks(&parsed, "1.2.3.255"));
        assert!(!blocks(&parsed, "1.2.4.0"));
        assert!(blocks(&parsed, "10.0.0.5"));
        assert!(!blocks(&parsed, "10.0.0.10"));
        assert!(blocks(&parsed, "5.6.7.9"));
    }

    #[test]
    fn parses_dat_lines_and_skips_levels_above_127() {
        let parsed = parse(
            b"001.002.003.004 - 001.002.003.255 , 100 , Some Org\n\
              9.9.9.0 - 9.9.9.255 , 127 , Edge\n\
              8.8.8.0 - 8.8.8.255 , 128 , Allowed\n\
              7.7.7.0 - 7.7.7.255 , 200 , Allowed too\n\
              6.6.6.0 - 6.6.6.255 , notalevel , Bad\n",
        );
        assert_eq!(parsed.ranges, 2, "{parsed:?}");
        assert_eq!(parsed.skipped, 3, "{parsed:?}");
        assert!(blocks(&parsed, "1.2.3.4"));
        assert!(blocks(&parsed, "9.9.9.9"));
        assert!(!blocks(&parsed, "8.8.8.8"), "a level above 127 is not blocked");
        assert!(!blocks(&parsed, "7.7.7.7"), "a level above 127 is not blocked");
        assert!(!blocks(&parsed, "6.6.6.6"));
    }

    #[test]
    fn parses_cidr_and_single_addresses() {
        let parsed = parse(b"192.0.2.0/24\n198.51.100.7\n203.0.113.0/31\n10.1.2.3/33\n");
        assert_eq!(parsed.ranges, 3, "{parsed:?}");
        assert_eq!(parsed.skipped, 1, "a /33 is not a block: {parsed:?}");
        assert!(blocks(&parsed, "192.0.2.0"));
        assert!(blocks(&parsed, "192.0.2.255"));
        assert!(!blocks(&parsed, "192.0.3.0"));
        assert!(blocks(&parsed, "198.51.100.7"));
        assert!(!blocks(&parsed, "198.51.100.8"));
        assert!(blocks(&parsed, "203.0.113.1"));
        assert!(!blocks(&parsed, "203.0.113.2"));
    }

    #[test]
    fn parses_ipv6() {
        let parsed = parse(
            b"2001:db8::/32\n\
              2001:db9::1 - 2001:db9::ff\n\
              v6 org:2001:dba::1-2001:dba::2\n\
              ::ffff:5.5.5.5\n\
              2001:dbb::1\n",
        );
        assert_eq!(parsed.ranges, 5, "{parsed:?}");
        assert_eq!(parsed.skipped, 0, "{parsed:?}");
        assert!(blocks(&parsed, "2001:db8:ffff::1"));
        assert!(!blocks(&parsed, "2001:dc0::1"));
        assert!(blocks(&parsed, "2001:db9::80"));
        assert!(!blocks(&parsed, "2001:db9::100"));
        assert!(blocks(&parsed, "2001:dba::2"));
        assert!(blocks(&parsed, "5.5.5.5"), "an IPv4-mapped entry blocks the IPv4 address");
        assert!(blocks(&parsed, "2001:dbb::1"));
        assert!(!blocks(&parsed, "1.2.3.4"));
    }

    #[test]
    fn counts_bad_lines_and_never_panics() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\xff\xfe\x00\x01garbage\x80\n");
        bytes.extend_from_slice(&vec![b'1'; 1 << 20]);
        bytes.push(b'\n');
        bytes.extend_from_slice(b"1.2.3.255 - 1.2.3.4\n");
        bytes.extend_from_slice(b"999.1.1.1\n");
        bytes.extend_from_slice(b"1.2.3.4 - 2001:db8::1\n");
        bytes.extend_from_slice(b"just words\n");
        bytes.extend_from_slice(b"name:\n");
        bytes.extend_from_slice(b"-\n/\n,\n:::\n1.2.3\n1.2.3.4.5\n01234.1.1.1\n");
        bytes.extend_from_slice(b"4.3.2.1\n");
        let parsed = parse(&bytes);
        assert_eq!(parsed.ranges, 1, "{parsed:?}");
        assert_eq!(parsed.skipped, 14, "{parsed:?}");
        assert!(blocks(&parsed, "4.3.2.1"));
        assert!(!blocks(&parsed, "1.2.3.100"), "a reversed range blocks nothing");
        // Random bytes of every kind, in lines of every length: never a panic.
        let mut state: u32 = 0x1234_5678;
        let mut noise = Vec::with_capacity(1 << 16);
        for _ in 0..(1 << 16) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            noise.push((state & 0xff) as u8);
        }
        let _ = parse(&noise);
        assert_eq!(parse(b"").ranges, 0);
    }

    #[test]
    fn stops_at_the_range_cap() {
        let (parsed, over) =
            parse_capped(b"1.1.1.1\n2.2.2.2\n3.3.3.3\n# a comment\n4.4.4.4\n5.5.5.5\n", 3);
        assert!(over, "{parsed:?}");
        assert_eq!(parsed.ranges, 3, "{parsed:?}");
        assert!(blocks(&parsed, "3.3.3.3"));
        assert!(!blocks(&parsed, "4.4.4.4"), "nothing past the cap goes in");
        let (parsed, over) = parse_capped(b"1.1.1.1\n2.2.2.2\n3.3.3.3\n", 3);
        assert!(!over, "exactly the cap is not over it: {parsed:?}");
        assert_eq!(parsed.ranges, 3);
    }

    #[test]
    fn a_line_at_the_length_cap_is_read_and_one_past_it_is_skipped() {
        let mut at_cap = vec![b' '; MAX_LINE_BYTES - "1.2.3.4".len()];
        at_cap.extend_from_slice(b"1.2.3.4\n");
        let mut past_cap = vec![b' '; MAX_LINE_BYTES + 1 - "5.6.7.8".len()];
        past_cap.extend_from_slice(b"5.6.7.8\n");
        let parsed = parse(&[at_cap, past_cap].concat());
        assert_eq!((parsed.ranges, parsed.skipped), (1, 1), "{parsed:?}");
        assert!(blocks(&parsed, "1.2.3.4"));
    }

    #[allow(dead_code)]
    fn unused(_: Ipv4Addr, _: Ipv6Addr, _: RangeInclusive<IpAddr>) {}
}
