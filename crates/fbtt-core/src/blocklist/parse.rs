//! The blocklist's lines, read into an engine filter: never fails, and counts what it could not use.
//!
//! One entry per line, the formats mixed freely:
//! - P2P (PeerGuardian): `name:1.2.3.4-1.2.3.255`, the range after the last colon for IPv4 (a name may
//!   carry colons and commas of its own); for IPv6, of the colons that leave a range, the one that
//!   leaves the narrowest;
//! - DAT (eMule `ipfilter.dat`): `1.2.3.4 - 1.2.3.255 , 100 , name`, where a level above 127 means "not
//!   blocked", so that line is skipped. A line with a comma whose first two fields are not a range and a
//!   level is not DAT, and is read as the other shapes (a P2P name may hold a comma);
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
pub const LINES_PER_CANCEL_CHECK: usize = 4096;
/// The most colons an IPv6 address has as text (`1:2:3:4:5:6:7::`), so the most a P2P line's IPv6
/// start address puts between the colon that ends the name and the range's dash.
const MAX_V6_COLONS: usize = 8;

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

/// The range one line blocks, or `None` when it is not an entry this reads. A dashed IPv6 line that
/// also reads as `name:range` is read as whichever reading blocks the fewest addresses. The cost of
/// that rule: a bare range whose start has a second group above its first and not above the end's
/// first (`2001:2002::-2003::`) reads as name `2001`, range `2002:: - 2003::`; no list writes ranges
/// like that.
fn entry(line: &str) -> Option<RangeInclusive<IpAddr>> {
    if line.contains(',')
        && let Some(dat) = dat(line)
    {
        // A DAT line, blocked or not: never read again as another shape.
        return dat;
    }
    match range(line) {
        // A dashed IPv6 line that reads whole may also read as `name:range` when the name is hex
        // digits (`123:2001:db8::1-2001:db8::ff`): the narrower reading is the one that was written.
        Some(whole) if whole.start().is_ipv6() && line.contains('-') => match named_v6(line) {
            Some(named) if span(&named) < span(&whole) => Some(named),
            _ => Some(whole),
        },
        Some(whole) => Some(whole),
        None => p2p(line),
    }
}

/// `range , level , name`: `Some(Some(range))` for a level of 127 or less, `Some(None)` for a DAT line
/// whose level means "not blocked", `None` for a line that is not DAT (its first field is not a range or
/// its second not a level), which may still be a P2P line whose name has a comma. A level that starts
/// with a digit but is no number this reads (too large, or with a fraction) is still a level, and is
/// above 127: such a line is never read again as P2P, where its name could name an address.
fn dat(line: &str) -> Option<Option<RangeInclusive<IpAddr>>> {
    let mut fields = line.split(',');
    let range = range(fields.next()?)?;
    let level = fields.next()?.trim();
    if !level.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let blocked = level.parse::<u32>().is_ok_and(|level| level <= 127);
    Some(blocked.then_some(range))
}

/// `name:range`. For IPv4 the range follows the last colon, so a name may carry colons (and may be
/// empty). The IPv6 half is [`named_v6`]: an IPv6 range has colons of its own, and of the colons that
/// can end a name the narrowest range wins, so a name segment made of hex digits cannot swallow the
/// start address.
///
/// Linear in the line's length: the IPv4 reading is one split at the last colon, and the IPv6 one
/// parses only the colons that can end a name (see [`named_v6`]). An address has no dash, so the
/// range's dash is the line's last one, and the start address before it holds at most
/// [`MAX_V6_COLONS`] colons: the colon ending the name is one of the last `MAX_V6_COLONS + 1` before
/// that dash (any colon further left would leave a start address no parser reads).
fn p2p(line: &str) -> Option<RangeInclusive<IpAddr>> {
    if let Some((_, tail)) = line.rsplit_once(':')
        && let Some(found) = range(tail)
        && found.start().is_ipv4()
    {
        return Some(found);
    }
    named_v6(line)
}

/// How many addresses past its first an IPv6 range covers; `u128::MAX` for a range that is not IPv6.
fn span(range: &RangeInclusive<IpAddr>) -> u128 {
    match (range.start(), range.end()) {
        (IpAddr::V6(start), IpAddr::V6(end)) => u128::from(*end).saturating_sub(u128::from(*start)),
        _ => u128::MAX,
    }
}

/// `name:range` with an IPv6 dash range: of the colons that can end a name (see [`p2p`]), the one
/// that leaves the narrowest range, the leftmost on a tie. A name segment made of hex digits also
/// reads as the first group of a longer start address (`a:b:2001:db8::1`); that reading starts
/// further from the end address, so the narrowest reading is the one that was written.
fn named_v6(line: &str) -> Option<RangeInclusive<IpAddr>> {
    let (head, _) = line.rsplit_once('-')?;
    let mut candidates: Vec<usize> = head
        .rmatch_indices(':')
        .take(MAX_V6_COLONS + 1)
        .map(|(at, _)| at)
        .collect();
    candidates.reverse();
    candidates
        .into_iter()
        .filter(|at| !line[..*at].trim().is_empty())
        .filter_map(|at| range(&line[at + 1..]).filter(|found| found.start().is_ipv6()))
        .min_by_key(span)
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
              Spaced Name: 5.6.7.8 - 5.6.7.9\n\
              Some Org, Inc:1.2.5.4-1.2.5.255\n\
              a,b:10.0.1.1-10.0.1.2\n",
        );
        assert_eq!(parsed.ranges, 5, "{parsed:?}");
        assert_eq!(parsed.skipped, 0, "{parsed:?}");
        assert!(blocks(&parsed, "1.2.5.4"), "a name with a comma");
        assert!(blocks(&parsed, "1.2.5.255"));
        assert!(blocks(&parsed, "10.0.1.2"), "a name with a comma");
        assert!(!blocks(&parsed, "10.0.1.3"));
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
              6.6.6.0 - 6.6.6.255 , notalevel , Bad\n\
              5.5.5.0 - 5.5.5.255 , 0 , Org: with a colon\n\
              4.4.4.0 - 4.4.4.255 , 200 , Allowed:3.3.3.3\n\
              2.2.2.0 - 2.2.2.255 , 4294967296 , Huge:3.3.3.9\n\
              2.2.3.0 - 2.2.3.255 , 200.5 , Fraction:3.3.3.10\n",
        );
        assert_eq!(parsed.ranges, 3, "{parsed:?}");
        assert_eq!(parsed.skipped, 6, "{parsed:?}");
        assert!(
            !blocks(&parsed, "3.3.3.9")
                && !blocks(&parsed, "3.3.3.10")
                && !blocks(&parsed, "2.2.2.2"),
            "a level that is no number is above 127, and the line is never read as P2P"
        );
        assert!(blocks(&parsed, "5.5.5.5"), "a DAT name with a colon");
        assert!(
            !blocks(&parsed, "4.4.4.4"),
            "a level above 127 is not blocked"
        );
        assert!(
            !blocks(&parsed, "3.3.3.3"),
            "a DAT line is never read again as P2P"
        );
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
              2001:dbb::1\n\
              eight:1:2:3:4:5:6:7::-1:2:3:4:5:6:7:ff\n",
        );
        assert_eq!(parsed.ranges, 6, "{parsed:?}");
        assert!(
            blocks(&parsed, "1:2:3:4:5:6:7:80"),
            "a start address with eight colons"
        );
        assert!(!blocks(&parsed, "2:3:4:5:6:7::"));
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
    fn a_name_with_hex_segments_keeps_the_narrow_ipv6_range() {
        let parsed = parse(
            b"a:b:2001:db8::1-2001:db8::ff\n\
              ISP:123:2001:dba::1-2001:dba::ff\n\
              123:2001:dbc::1-2001:dbc::ff\n",
        );
        assert_eq!(parsed.ranges, 3, "{parsed:?}");
        assert_eq!(parsed.skipped, 0, "{parsed:?}");
        assert!(blocks(&parsed, "2001:db8::80"));
        assert!(blocks(&parsed, "2001:dba::80"));
        assert!(blocks(&parsed, "2001:dbc::80"));
        assert!(
            !blocks(&parsed, "1000::1"),
            "a hex name segment blocks nothing below the written range"
        );
        assert!(
            !blocks(&parsed, "2001:470::1"),
            "a hex name segment blocks nothing below the written range"
        );
        assert!(!blocks(&parsed, "a:b:2001:db8::2"));
        assert!(!blocks(&parsed, "123:2001:dba::2"));
        assert!(!blocks(&parsed, "2001:db8::100"));
    }

    #[test]
    fn a_bare_ipv6_range_is_read_whole() {
        let parsed = parse(
            b"2001:db8::-2001:db8:ffff:ffff:ffff:ffff:ffff:ffff\n\
              2001:db9::1 - 2001:db9::ff\n",
        );
        assert_eq!(parsed.ranges, 2, "{parsed:?}");
        assert_eq!(parsed.skipped, 0, "{parsed:?}");
        assert!(blocks(&parsed, "2001:db8:8000::1"));
        assert!(blocks(&parsed, "2001:db8::"));
        assert!(!blocks(&parsed, "2001:db7:ffff::1"));
        assert!(blocks(&parsed, "2001:db9::80"));
    }

    #[test]
    fn equal_ipv6_readings_are_one_entry() {
        let parsed = parse(b"n:0:0::5-::9\n");
        assert_eq!(parsed.ranges, 1, "{parsed:?}");
        assert_eq!(parsed.skipped, 0, "{parsed:?}");
        assert!(blocks(&parsed, "::7"));
        assert!(!blocks(&parsed, "::a"));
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
        // 500 colons on one line: read in linear time, and not an entry.
        bytes.extend_from_slice("x:".repeat(500).as_bytes());
        bytes.extend_from_slice(b"-::1\n");
        let parsed = parse(&bytes);
        assert_eq!(parsed.ranges, 1, "{parsed:?}");
        assert_eq!(parsed.skipped, 15, "{parsed:?}");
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
