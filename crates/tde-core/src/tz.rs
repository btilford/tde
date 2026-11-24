//! The local time zone from the system tz database (story tde-history-view): a
//! [`Zone`] for the date picker's ranges and History's days, DST-correct.
//!
//! - [`TzZone::from_tzif`] reads a compiled zone file (RFC 8536, TZif versions 1 to
//!   4): its transitions, and the POSIX TZ footer that carries the rule past the last
//!   one (the "slim" files most distributions ship stop at the present day).
//! - [`TzZone::from_posix`] reads a POSIX TZ string on its own: `EST5EDT,M3.2.0,M11.1.0`.
//! - [`local`] finds this machine's zone: `$TZ` (a name under the zoneinfo
//!   directory, an absolute path, or a POSIX string), else `/etc/localtime`, else UTC.
//!   [`resolve`] is the same with the environment and the file system passed in, so
//!   the tests never depend on the host's zone.
//!
//! No crate: the format is small and stable, and nothing else in tde needs a date
//! library. Windows has no zoneinfo directory; there `$TZ` (as a POSIX string)
//! applies, else UTC.

use std::path::{Path, PathBuf};

use crate::daterange::{Date, Zone, days_in_month};

const DAY: i64 = 86_400;

/// Why a zone file or TZ string could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("time zone: {0}")]
pub struct TzError(String);

fn err<T>(why: impl Into<String>) -> Result<T, TzError> {
    Err(TzError(why.into()))
}

/// One local time type: the offset east of UTC and whether it is daylight time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalType {
    offset: i32,
    dst: bool,
}

/// A zone from the tz database: transitions, then a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TzZone {
    /// When each transition happens (UTC seconds) and the type it switches to.
    transitions: Vec<(i64, usize)>,
    types: Vec<LocalType>,
    /// The rule after the last transition, from the file's footer.
    rule: Option<Posix>,
}

impl TzZone {
    /// Coordinated Universal Time.
    pub fn utc() -> Self {
        Self {
            transitions: Vec::new(),
            types: vec![LocalType {
                offset: 0,
                dst: false,
            }],
            rule: None,
        }
    }

    /// A compiled zone file (TZif).
    ///
    /// # Errors
    /// [`TzError`] when the bytes are not a TZif file or are cut short.
    pub fn from_tzif(bytes: &[u8]) -> Result<Self, TzError> {
        let mut r = Reader { bytes, at: 0 };
        let v1 = Header::read(&mut r)?;
        if v1.version == 0 {
            return v1.body(&mut r, 4);
        }
        // Version 2 and later repeat the data with 64-bit times; skip the 32-bit copy.
        r.skip(v1.size(4))?;
        let v2 = Header::read(&mut r)?;
        let mut zone = v2.body(&mut r, 8)?;
        let footer = r.rest();
        let footer = std::str::from_utf8(footer).map_err(|_| TzError("footer".into()))?;
        let footer = footer.trim_matches('\n');
        if !footer.is_empty() {
            zone.rule = Some(Posix::parse(footer)?);
        }
        Ok(zone)
    }

    /// A POSIX TZ string: `EST5EDT,M3.2.0,M11.1.0`, `<+0530>-5:30`.
    ///
    /// # Errors
    /// [`TzError`] naming the part that does not parse.
    pub fn from_posix(text: &str) -> Result<Self, TzError> {
        let rule = Posix::parse(text)?;
        Ok(Self {
            transitions: Vec::new(),
            types: vec![LocalType {
                offset: rule.std,
                dst: false,
            }],
            rule: Some(rule),
        })
    }
}

impl Zone for TzZone {
    fn offset_at(&self, utc: i64) -> i32 {
        let after_last = self.transitions.last().is_none_or(|(t, _)| utc >= *t);
        if after_last && let Some(rule) = &self.rule {
            return rule.offset_at(utc);
        }
        let i = self.transitions.partition_point(|(t, _)| *t <= utc);
        let ty = match i {
            // Before the first transition: local time type 0 (RFC 8536 section 3.2).
            0 => self.types.first().copied(),
            i => self.types.get(self.transitions[i - 1].1).copied(),
        };
        ty.map_or(0, |t| t.offset)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], TzError> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.bytes.len());
        let Some(end) = end else {
            return err("the file is cut short");
        };
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn skip(&mut self, n: usize) -> Result<(), TzError> {
        self.take(n).map(|_| ())
    }

    fn u32(&mut self) -> Result<usize, TzError> {
        let b = self.take(4)?;
        let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        usize::try_from(n).map_err(|_| TzError("count".into()))
    }

    fn time(&mut self, size: usize) -> Result<i64, TzError> {
        let b = self.take(size)?;
        Ok(if size == 4 {
            i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        } else {
            i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        })
    }

    fn rest(&self) -> &[u8] {
        &self.bytes[self.at..]
    }
}

struct Header {
    version: u8,
    isut: usize,
    isstd: usize,
    leap: usize,
    time: usize,
    types: usize,
    chars: usize,
}

impl Header {
    fn read(r: &mut Reader<'_>) -> Result<Self, TzError> {
        if r.take(4)? != b"TZif" {
            return err("not a TZif file");
        }
        let version = match r.take(1)?[0] {
            0 => 0,
            b @ b'2'..=b'9' => b - b'0',
            _ => return err("unknown TZif version"),
        };
        r.skip(15)?;
        Ok(Self {
            version,
            isut: r.u32()?,
            isstd: r.u32()?,
            leap: r.u32()?,
            time: r.u32()?,
            types: r.u32()?,
            chars: r.u32()?,
        })
    }

    /// The data block's length with `size`-byte times.
    fn size(&self, size: usize) -> usize {
        self.time * (size + 1)
            + self.types * 6
            + self.chars
            + self.leap * (size + 4)
            + self.isstd
            + self.isut
    }

    fn body(&self, r: &mut Reader<'_>, size: usize) -> Result<TzZone, TzError> {
        if self.types == 0 {
            return err("no local time types");
        }
        let mut times = Vec::with_capacity(self.time);
        for _ in 0..self.time {
            times.push(r.time(size)?);
        }
        let index = r.take(self.time)?.to_vec();
        let mut types = Vec::with_capacity(self.types);
        for _ in 0..self.types {
            let b = r.take(6)?;
            types.push(LocalType {
                offset: i32::from_be_bytes([b[0], b[1], b[2], b[3]]),
                dst: b[4] != 0,
            });
        }
        r.skip(self.chars + self.leap * (size + 4) + self.isstd + self.isut)?;
        let mut transitions = Vec::with_capacity(self.time);
        for (t, i) in times.into_iter().zip(index) {
            let i = usize::from(i);
            if i >= types.len() {
                return err("a transition names a missing type");
            }
            transitions.push((t, i));
        }
        Ok(TzZone {
            transitions,
            types,
            rule: None,
        })
    }
}

/// When in the year a POSIX rule switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Day {
    /// `Jn`: day 1 to 365, never counting 29 February.
    Julian(u16),
    /// `n`: day 0 to 365, counting 29 February.
    Zero(u16),
    /// `Mm.w.d`: weekday `d` (0 is Sunday) of week `w` (5 is the last) of month `m`.
    Month(u8, u8, u8),
}

impl Day {
    fn date(self, year: i32) -> Option<Date> {
        let jan1 = Date::new(year, 1, 1)?;
        Some(match self {
            Self::Julian(n) => {
                let leap = days_in_month(year, 2) == 29;
                let n = i64::from(n);
                jan1.add_days(if leap && n >= 60 { n } else { n - 1 })
            }
            Self::Zero(n) => jan1.add_days(i64::from(n)),
            Self::Month(m, w, d) => {
                let first = Date::new(year, m, 1)?;
                // Weekday index: 0 Monday .. 6 Sunday; POSIX: 0 Sunday .. 6 Saturday.
                let first_posix = (first.weekday().index() + 1) % 7;
                let offset = (d + 7 - first_posix) % 7;
                let mut day = 1 + offset + 7 * (w - 1);
                while day > days_in_month(year, m) {
                    day -= 7;
                }
                Date::new(year, m, day)?
            }
        })
    }
}

/// A switch: the day and the local time of day it happens at, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Switch {
    day: Day,
    time: i64,
}

/// A POSIX TZ rule: standard offset, and daylight time with its switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Posix {
    /// Seconds east of UTC in standard time.
    std: i32,
    /// Daylight time: its offset and the switches into and out of it.
    dst: Option<(i32, Switch, Switch)>,
}

impl Posix {
    fn parse(text: &str) -> Result<Self, TzError> {
        let mut p = Parser {
            s: text.as_bytes(),
            at: 0,
        };
        p.name()?;
        let std = -p.offset()?;
        if p.done() {
            return Ok(Self { std, dst: None });
        }
        p.name()?;
        let dst_off = if p.peek().is_some_and(|c| c != b',') {
            -p.offset()?
        } else {
            std + 3600
        };
        // No rule given: the US rule, as POSIX implementations assume.
        let (start, end) = if p.done() {
            (
                Switch {
                    day: Day::Month(3, 2, 0),
                    time: 7200,
                },
                Switch {
                    day: Day::Month(11, 1, 0),
                    time: 7200,
                },
            )
        } else {
            p.expect(b',')?;
            let start = p.switch()?;
            p.expect(b',')?;
            let end = p.switch()?;
            (start, end)
        };
        if !p.done() {
            return err(format!("{text}: unexpected text at {}", p.at));
        }
        Ok(Self {
            std,
            dst: Some((dst_off, start, end)),
        })
    }

    fn offset_at(&self, utc: i64) -> i32 {
        let Some((dst, start, end)) = self.dst else {
            return self.std;
        };
        let year = Date::from_days((utc + i64::from(self.std)).div_euclid(DAY)).year();
        let at = |s: Switch, y: i32, off: i32| {
            s.day
                .date(y)
                .map(|d| d.days() * DAY + s.time - i64::from(off))
        };
        // Check the year around `utc` and its neighbours, so a switch near New Year
        // (or a rule with times past 24:00) is not missed.
        let mut last: Option<(i64, bool)> = None;
        for y in [year - 1, year, year + 1] {
            for (t, into) in [(at(start, y, self.std), true), (at(end, y, dst), false)] {
                if let Some(t) = t
                    && t <= utc
                    && last.is_none_or(|(l, _)| t > l)
                {
                    last = Some((t, into));
                }
            }
        }
        match last {
            Some((_, true)) => dst,
            _ => self.std,
        }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }

    fn done(&self) -> bool {
        self.at >= self.s.len()
    }

    fn expect(&mut self, c: u8) -> Result<(), TzError> {
        if self.peek() == Some(c) {
            self.at += 1;
            Ok(())
        } else {
            err(format!("expected {:?} at {}", char::from(c), self.at))
        }
    }

    fn name(&mut self) -> Result<(), TzError> {
        if self.peek() == Some(b'<') {
            while let Some(c) = self.peek() {
                self.at += 1;
                if c == b'>' {
                    return Ok(());
                }
            }
            return err("unclosed <");
        }
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.at += 1;
        }
        if self.at - start < 3 {
            return err(format!("a zone name needs 3 letters at {start}"));
        }
        Ok(())
    }

    fn number(&mut self) -> Result<i64, TzError> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        std::str::from_utf8(&self.s[start..self.at])
            .ok()
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| TzError(format!("expected a number at {start}")))
    }

    /// `[+-]hh[:mm[:ss]]`, in seconds.
    fn hms(&mut self) -> Result<i64, TzError> {
        let sign = match self.peek() {
            Some(b'-') => {
                self.at += 1;
                -1
            }
            Some(b'+') => {
                self.at += 1;
                1
            }
            _ => 1,
        };
        let mut secs = self.number()? * 3600;
        for scale in [60, 1] {
            if self.peek() != Some(b':') {
                break;
            }
            self.at += 1;
            secs += self.number()? * scale;
        }
        if secs > 167 * 3600 {
            return err("an offset or time over 167 hours");
        }
        Ok(sign * secs)
    }

    /// A POSIX offset, as written: west of UTC is positive.
    fn offset(&mut self) -> Result<i32, TzError> {
        i32::try_from(self.hms()?).map_err(|_| TzError("offset".into()))
    }

    fn small(&mut self, lo: i64, hi: i64) -> Result<u16, TzError> {
        let at = self.at;
        let n = self.number()?;
        if !(lo..=hi).contains(&n) {
            return err(format!("{n} is out of range at {at}"));
        }
        u16::try_from(n).map_err(|_| TzError("range".into()))
    }

    fn switch(&mut self) -> Result<Switch, TzError> {
        let day = match self.peek() {
            Some(b'J') => {
                self.at += 1;
                Day::Julian(self.small(1, 365)?)
            }
            Some(b'M') => {
                self.at += 1;
                let m = self.small(1, 12)?;
                self.expect(b'.')?;
                let w = self.small(1, 5)?;
                self.expect(b'.')?;
                let d = self.small(0, 6)?;
                let b = |n: u16| u8::try_from(n).unwrap_or(0);
                Day::Month(b(m), b(w), b(d))
            }
            _ => Day::Zero(self.small(0, 365)?),
        };
        let time = if self.peek() == Some(b'/') {
            self.at += 1;
            self.hms()?
        } else {
            7200
        };
        Ok(Switch { day, time })
    }
}

/// Where the local zone came from, for a warning or `tde doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `$TZ`, as a zone name, path or POSIX string.
    Env(String),
    /// A zone file, `/etc/localtime` or under the zoneinfo directory.
    File(PathBuf),
    /// Nothing was found, or it did not parse: UTC.
    Utc(Option<String>),
}

/// The zoneinfo directories searched for a `$TZ` name, in order.
pub const ZONEINFO: [&str; 3] = [
    "/usr/share/zoneinfo",
    "/usr/lib/zoneinfo",
    "/usr/share/lib/zoneinfo",
];

/// The zone this machine uses: [`resolve`] over the real environment and files.
pub fn local() -> (TzZone, Source) {
    let tz = std::env::var("TZ").ok();
    let tzdir = std::env::var_os("TZDIR").map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = tzdir.into_iter().collect();
    dirs.extend(ZONEINFO.iter().map(PathBuf::from));
    resolve(tz.as_deref(), &dirs, |p| std::fs::read(p).ok())
}

/// The zone for `$TZ` (`tz`), looking names up under `dirs` and reading files with
/// `read`:
///
/// - unset: `/etc/localtime`, else UTC.
/// - empty, or `UTC`: UTC.
/// - an absolute path (with or without a leading `:`): that file.
/// - a name (`Europe/Paris`, with or without `:`): that file under the first of
///   `dirs` that has it.
/// - anything else: a POSIX TZ string.
///
/// A zone that cannot be read falls back to UTC and says why in [`Source::Utc`].
pub fn resolve(
    tz: Option<&str>,
    dirs: &[PathBuf],
    read: impl Fn(&Path) -> Option<Vec<u8>>,
) -> (TzZone, Source) {
    let file = |p: &Path| read(p).map(|b| TzZone::from_tzif(&b));
    let Some(tz) = tz else {
        let etc = Path::new("/etc/localtime");
        return match file(etc) {
            Some(Ok(z)) => (z, Source::File(etc.to_path_buf())),
            Some(Err(e)) => (TzZone::utc(), Source::Utc(Some(e.to_string()))),
            None => (TzZone::utc(), Source::Utc(None)),
        };
    };
    let name = tz.strip_prefix(':').unwrap_or(tz);
    if name.is_empty() || name == "UTC" || name == "UTC0" {
        return (TzZone::utc(), Source::Env(tz.to_owned()));
    }
    let utc = |why: String| (TzZone::utc(), Source::Utc(Some(why)));
    if Path::new(name).is_absolute() {
        return match file(Path::new(name)) {
            Some(Ok(z)) => (z, Source::Env(tz.to_owned())),
            Some(Err(e)) => utc(format!("TZ={tz}: {e}")),
            None => utc(format!("TZ={tz}: no such file")),
        };
    }
    let looks_like_name = name.contains('/') || !name.bytes().any(|c| c.is_ascii_digit());
    let safe = !name.split('/').any(|part| part == ".." || part.is_empty());
    if looks_like_name && safe {
        for d in dirs {
            if let Some(found) = file(&d.join(name)) {
                return match found {
                    Ok(z) => (z, Source::Env(tz.to_owned())),
                    Err(e) => utc(format!("TZ={tz}: {e}")),
                };
            }
        }
    }
    match TzZone::from_posix(name) {
        Ok(z) => (z, Source::Env(tz.to_owned())),
        Err(e) => utc(format!("TZ={tz}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daterange::{LocalDateTime, Range, from_epoch, to_epoch};

    fn d(y: i32, m: u8, day: u8) -> Date {
        Date::new(y, m, day).expect("date")
    }

    fn utc(y: i32, m: u8, day: u8, h: i64, min: i64) -> i64 {
        d(y, m, day).days() * DAY + h * 3600 + min * 60
    }

    /// Build TZif bytes: version 2, the 32-bit block empty of transitions, then the
    /// 64-bit block and a footer. An invented zone, never the host's.
    fn tzif(transitions: &[(i64, u8)], types: &[(i32, bool)], footer: &str) -> Vec<u8> {
        let header = |out: &mut Vec<u8>, time: usize, typ: usize, chars: usize| {
            out.extend_from_slice(b"TZif2");
            out.extend_from_slice(&[0; 15]);
            for n in [0, 0, 0, time, typ, chars] {
                out.extend_from_slice(&u32::try_from(n).expect("small").to_be_bytes());
            }
        };
        let mut out = Vec::new();
        // v1: one type, no transitions.
        header(&mut out, 0, 1, 4);
        out.extend_from_slice(&0i32.to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(b"XXX\0");
        header(&mut out, transitions.len(), types.len(), 4);
        for (t, _) in transitions {
            out.extend_from_slice(&t.to_be_bytes());
        }
        out.extend(transitions.iter().map(|(_, i)| *i));
        for (off, dst) in types {
            out.extend_from_slice(&off.to_be_bytes());
            out.extend_from_slice(&[u8::from(*dst), 0]);
        }
        out.extend_from_slice(b"XXX\0");
        out.push(b'\n');
        out.extend_from_slice(footer.as_bytes());
        out.push(b'\n');
        out
    }

    /// An invented northern zone: UTC-5, daylight UTC-4 from the second Sunday of
    /// March to the first Sunday of November, with transitions written for 2025 only.
    fn north() -> TzZone {
        let bytes = tzif(
            &[(utc(2025, 3, 9, 7, 0), 1), (utc(2025, 11, 2, 6, 0), 0)],
            &[(-5 * 3600, false), (-4 * 3600, true)],
            "XST5XDT,M3.2.0,M11.1.0",
        );
        TzZone::from_tzif(&bytes).expect("parses")
    }

    #[test]
    fn transitions_in_the_file_apply() {
        let z = north();
        assert_eq!(z.offset_at(utc(2025, 1, 10, 12, 0)), -5 * 3600);
        assert_eq!(z.offset_at(utc(2025, 3, 9, 6, 59)), -5 * 3600);
        assert_eq!(z.offset_at(utc(2025, 3, 9, 7, 0)), -4 * 3600);
        assert_eq!(z.offset_at(utc(2025, 7, 1, 0, 0)), -4 * 3600);
    }

    #[test]
    fn the_footer_rule_carries_on_after_the_last_transition() {
        let z = north();
        // 2026: second Sunday of March is the 8th, first Sunday of November the 1st.
        assert_eq!(z.offset_at(utc(2026, 3, 8, 6, 59)), -5 * 3600);
        assert_eq!(z.offset_at(utc(2026, 3, 8, 7, 0)), -4 * 3600);
        assert_eq!(z.offset_at(utc(2026, 11, 1, 5, 59)), -4 * 3600);
        assert_eq!(z.offset_at(utc(2026, 11, 1, 6, 0)), -5 * 3600);
        assert_eq!(z.offset_at(utc(2031, 6, 1, 0, 0)), -4 * 3600);
    }

    #[test]
    fn dst_days_have_23_and_25_hours_in_a_file_zone() {
        let z = north();
        let hours = |day: Date| {
            let (s, e) = Range::day(day).to_epoch(&z);
            (e.expect("end") - s.expect("start")) / 3600
        };
        assert_eq!(hours(d(2026, 3, 8)), 23);
        assert_eq!(hours(d(2026, 11, 1)), 25);
        assert_eq!(hours(d(2026, 11, 2)), 24);
        let local = from_epoch(&z, utc(2026, 11, 24, 3, 30));
        assert_eq!(local, LocalDateTime::new(d(2026, 11, 23), 22 * 60 + 30));
        let back = to_epoch(&z, local);
        assert_eq!(back, utc(2026, 11, 24, 3, 30));
    }

    #[test]
    fn before_the_first_transition_is_type_0() {
        let z = north();
        assert_eq!(z.offset_at(utc(1990, 7, 1, 0, 0)), -5 * 3600);
    }

    #[test]
    fn before_the_first_transition_is_type_0_even_when_it_is_daylight() {
        // Invented: type 0 is a daylight type, so "the first standard type" and
        // "type 0" disagree before the first transition.
        let bytes = tzif(
            &[(utc(1950, 1, 1, 0, 0), 1)],
            &[(-4 * 3600, true), (-5 * 3600, false)],
            "",
        );
        let z = TzZone::from_tzif(&bytes).expect("parses");
        assert_eq!(z.offset_at(utc(1940, 6, 1, 0, 0)), -4 * 3600, "type 0");
        assert_eq!(z.offset_at(utc(1960, 6, 1, 0, 0)), -5 * 3600);
    }

    #[test]
    fn a_southern_rule_spans_new_year() {
        // Invented: UTC+10, daylight UTC+11 from the first Sunday of September to
        // the first Sunday of April at 03:00 local daylight time.
        let z = TzZone::from_posix("QST-10QDT,M9.1.0,M4.1.0/3").expect("parses");
        assert_eq!(z.offset_at(utc(2026, 1, 1, 0, 0)), 11 * 3600);
        assert_eq!(z.offset_at(utc(2026, 6, 1, 0, 0)), 10 * 3600);
        assert_eq!(z.offset_at(utc(2026, 12, 31, 23, 0)), 11 * 3600);
        // First Sunday of April 2026 is the 5th: 03:00 +11 is 16:00 UTC the 4th.
        assert_eq!(z.offset_at(utc(2026, 4, 4, 15, 59)), 11 * 3600);
        assert_eq!(z.offset_at(utc(2026, 4, 4, 16, 0)), 10 * 3600);
    }

    #[test]
    fn posix_strings_parse_offsets_quoted_names_and_julian_days() {
        let z = TzZone::from_posix("<+0530>-5:30").expect("parses");
        assert_eq!(z.offset_at(0), 5 * 3600 + 1800);
        let z = TzZone::from_posix("ABC3").expect("parses");
        assert_eq!(z.offset_at(0), -3 * 3600);
        // Daylight with no rule takes the US rule; no offset is one hour ahead.
        let z = TzZone::from_posix("ABC5DEF").expect("parses");
        assert_eq!(z.offset_at(utc(2026, 7, 1, 0, 0)), -4 * 3600);
        let z = TzZone::from_posix("ABC0DEF,J60/0,J300/0").expect("parses");
        assert_eq!(z.offset_at(utc(2028, 3, 1, 0, 0)), 3600, "J60 is 1 March");
        assert_eq!(z.offset_at(utc(2028, 2, 29, 12, 0)), 0);
        for bad in ["", "AB5", "ABC", "ABC5DEF,M13.1.0,M1.1.0", "ABC5DEF,M3.2.0"] {
            assert!(TzZone::from_posix(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_month_rule_takes_the_last_week_when_asked() {
        // Invented: daylight from the last Sunday of March at 01:00 UTC to the last
        // Sunday of November.
        let z = TzZone::from_posix("XET0XEST,M3.5.0/1,M11.5.0/2").expect("parses");
        // Last Sunday of March 2026 is the 29th.
        assert_eq!(z.offset_at(utc(2026, 3, 29, 0, 59)), 0);
        assert_eq!(z.offset_at(utc(2026, 3, 29, 1, 0)), 3600);
        // Last Sunday of November 2026 is the 29th, 02:00 local daylight = 01:00 UTC.
        assert_eq!(z.offset_at(utc(2026, 11, 29, 0, 59)), 3600);
        assert_eq!(z.offset_at(utc(2026, 11, 29, 1, 0)), 0);
    }

    #[test]
    fn bad_files_are_errors_not_panics() {
        assert!(TzZone::from_tzif(b"").is_err());
        assert!(TzZone::from_tzif(b"TZif2").is_err());
        let mut good = tzif(&[(0, 0)], &[(0, false)], "UTC0");
        good.truncate(good.len() - 20);
        assert!(TzZone::from_tzif(&good).is_err());
        let wild = tzif(&[(0, 7)], &[(0, false)], "UTC0");
        assert!(TzZone::from_tzif(&wild).is_err());
    }

    #[test]
    fn resolve_follows_tz_then_localtime_then_utc() {
        let zone = tzif(&[], &[(3600, false)], "XCT-1");
        let files = |p: &Path| {
            let p = p.to_string_lossy();
            (p == "/etc/localtime" || p == "/zi/Invented/City" || p == "/abs/zone")
                .then(|| zone.clone())
        };
        let dirs = [PathBuf::from("/nowhere"), PathBuf::from("/zi")];
        let (z, src) = resolve(None, &dirs, files);
        assert_eq!(
            (z.offset_at(0), src),
            (3600, Source::File("/etc/localtime".into()))
        );
        let (z, src) = resolve(Some("Invented/City"), &dirs, files);
        assert_eq!(
            (z.offset_at(0), src),
            (3600, Source::Env("Invented/City".into()))
        );
        let (z, _) = resolve(Some(":Invented/City"), &dirs, files);
        assert_eq!(z.offset_at(0), 3600);
        let (z, _) = resolve(Some("/abs/zone"), &dirs, files);
        assert_eq!(z.offset_at(0), 3600);
        let (z, src) = resolve(Some("ABC-2"), &dirs, files);
        assert_eq!((z.offset_at(0), src), (7200, Source::Env("ABC-2".into())));
        let (z, src) = resolve(Some("UTC"), &dirs, files);
        assert_eq!((z.offset_at(0), src), (0, Source::Env("UTC".into())));
        let (z, src) = resolve(Some("Nowhere/Place"), &dirs, files);
        assert_eq!(z.offset_at(0), 0);
        assert!(matches!(src, Source::Utc(Some(_))));
        let (z, src) = resolve(Some("../../etc/zone"), &dirs, files);
        assert_eq!(z.offset_at(0), 0, "no climbing out of the zoneinfo dir");
        assert!(matches!(src, Source::Utc(Some(_))));
        let (z, src) = resolve(None, &dirs, |_| None);
        assert_eq!((z.offset_at(0), src), (0, Source::Utc(None)));
    }
}
