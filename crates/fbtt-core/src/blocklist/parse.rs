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
use std::sync::atomic::{AtomicBool, Ordering};

/// The longest line read, in bytes. A longer one is skipped and counted.
pub const MAX_LINE_BYTES: usize = 1024;
/// How many lines are read between two looks at the cancel flag.
pub(crate) const LINES_PER_CANCEL_CHECK: usize = 4096;

/// A parse stopped because its load was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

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
    let never = AtomicBool::new(false);
    match parse_capped(bytes, fbt::MAX_IP_FILTER_RANGES, &never) {
        Ok((parsed, _)) => parsed,
        Err(Cancelled) => Parsed::default(),
    }
}

/// [`parse`] with the cap given, and whether the list had more entries than the cap (the reading stopped
/// at the first entry past it, so `ranges` is never above `cap`). `cancel` is looked at before the first
/// line and every [`LINES_PER_CANCEL_CHECK`] lines after it: once it is set the parse stops with
/// [`Cancelled`].
pub(crate) fn parse_capped(
    bytes: &[u8],
    cap: usize,
    cancel: &AtomicBool,
) -> Result<(Parsed, bool), Cancelled> {
    let mut parsed = Parsed::default();
    // A BOM is not part of the first line's entry.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    for (index, raw) in bytes.split(|byte| *byte == b'\n').enumerate() {
        if index % LINES_PER_CANCEL_CHECK == 0 && cancel.load(Ordering::Relaxed) {
            return Err(Cancelled);
        }
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.len() > MAX_LINE_BYTES {
            parsed.skipped += 1;
            continue;
        }
        let Ok(line) = std::str::from_utf8(raw) else {
            parsed.skipped += 1;
            continue;
        };
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let Some(range) = entry(line) else {
            parsed.skipped += 1;
            continue;
        };
        // One entry adds at most two disjoint ranges to the filter (itself and the far end of a range it
        // splits), so the engine's own cap is checked the same way the engine checks it: the filter never
        // silently drops an entry this count says went in.
        if parsed.ranges >= cap || parsed.filter.len().saturating_add(2) > fbt::MAX_IP_FILTER_RANGES
        {
            return Ok((parsed, true));
        }
        parsed.filter.block(range);
        parsed.ranges += 1;
    }
    Ok((parsed, false))
}

/// The range one line blocks, or `None` when it is not an entry this reads.
fn entry(line: &str) -> Option<RangeInclusive<IpAddr>> {
    if line.contains(',') {
        return dat(line);
    }
    if let Some(range) = range(line) {
        return Some(range);
    }
    p2p(line)
}

/// `range , level , name`: blocked only for a level of 127 or less.
fn dat(line: &str) -> Option<RangeInclusive<IpAddr>> {
    let mut fields = line.split(',');
    let range = range(fields.next()?)?;
    let level: u32 = fields.next()?.trim().parse().ok()?;
    (level <= 127).then_some(range)
}

/// `name:range`. For IPv4 the range follows the last colon, so a name may carry colons (and may be
/// empty). An IPv6 range has colons of its own, so the first colon that leaves a range (`a-b`) behind
/// it ends the name, which then must not be empty: without the dash, any tail of an address would do.
fn p2p(line: &str) -> Option<RangeInclusive<IpAddr>> {
    if let Some((_, tail)) = line.rsplit_once(':')
        && let Some(found) = range(tail)
        && found.start().is_ipv4()
    {
        return Some(found);
    }
    line.match_indices(':')
        .filter(|(at, _)| !line[..*at].trim().is_empty())
        .map(|(at, _)| &line[at + 1..])
        .filter(|tail| tail.contains('-'))
        .find_map(|tail| range(tail).filter(|found| found.start().is_ipv6()))
}

/// `a - b`, `a/bits` or a single address, both ends of one family and the start not above the end.
/// IPv4-mapped IPv6 addresses are their IPv4 address.
fn range(text: &str) -> Option<RangeInclusive<IpAddr>> {
    let text = text.trim();
    let (start, end) = if let Some((start, end)) = text.split_once('-') {
        (address(start)?, address(end)?)
    } else if let Some((base, bits)) = text.split_once('/') {
        cidr(address(base)?, bits.trim().parse().ok()?)?
    } else {
        let only = address(text)?;
        (only, only)
    };
    let in_order = match (start, end) {
        (IpAddr::V4(start), IpAddr::V4(end)) => start <= end,
        (IpAddr::V6(start), IpAddr::V6(end)) => start <= end,
        _ => false,
    };
    in_order.then_some(start..=end)
}

/// The first and last address of `base/bits`.
fn cidr(base: IpAddr, bits: u8) -> Option<(IpAddr, IpAddr)> {
    match base {
        IpAddr::V4(base) => {
            let host = 32u32.checked_sub(u32::from(bits))?;
            let mask = u32::MAX.checked_shl(host).unwrap_or(0);
            let start = u32::from(base) & mask;
            Some((
                IpAddr::V4(Ipv4Addr::from(start)),
                IpAddr::V4(Ipv4Addr::from(start | !mask)),
            ))
        }
        IpAddr::V6(base) => {
            let host = 128u32.checked_sub(u32::from(bits))?;
            let mask = u128::MAX.checked_shl(host).unwrap_or(0);
            let start = u128::from(base) & mask;
            let (start, end) = (
                IpAddr::V6(Ipv6Addr::from(start)).to_canonical(),
                IpAddr::V6(Ipv6Addr::from(start | !mask)).to_canonical(),
            );
            // A block that straddles the IPv4-mapped space is neither family: not an entry.
            (start.is_ipv4() == end.is_ipv4()).then_some((start, end))
        }
    }
}

/// One address: IPv6 as the standard library reads it, IPv4 as four parts of one to three digits each,
/// leading zeros allowed (DAT files write `001.002.003.004`).
fn address(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    if text.contains(':') {
        return text
            .parse::<Ipv6Addr>()
            .ok()
            .map(|v6| IpAddr::V6(v6).to_canonical());
    }
    let mut octets = [0u8; 4];
    let mut parts = text.split('.');
    for octet in &mut octets {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *octet = part.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(IpAddr::V4(Ipv4Addr::from(octets)))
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
        assert!(
            !blocks(&parsed, "8.8.8.8"),
            "a level above 127 is not blocked"
        );
        assert!(
            !blocks(&parsed, "7.7.7.7"),
            "a level above 127 is not blocked"
        );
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
        assert!(
            blocks(&parsed, "5.5.5.5"),
            "an IPv4-mapped entry blocks the IPv4 address"
        );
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
        assert!(
            !blocks(&parsed, "1.2.3.100"),
            "a reversed range blocks nothing"
        );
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
        let never = AtomicBool::new(false);
        let (parsed, over) = parse_capped(
            b"1.1.1.1\n2.2.2.2\n3.3.3.3\n# a comment\n4.4.4.4\n5.5.5.5\n",
            3,
            &never,
        )
        .expect("not cancelled");
        assert!(over, "{parsed:?}");
        assert_eq!(parsed.ranges, 3, "{parsed:?}");
        assert!(blocks(&parsed, "3.3.3.3"));
        assert!(!blocks(&parsed, "4.4.4.4"), "nothing past the cap goes in");
        let (parsed, over) =
            parse_capped(b"1.1.1.1\n2.2.2.2\n3.3.3.3\n", 3, &never).expect("not cancelled");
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
}
