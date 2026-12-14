//! Minimal semantic versions and dependency range constraints for skill locking (D05-02), with
//! zero external crates: the workspace has no semver dependency and none may be added.
//!
//! A *version* is `major.minor.patch` with an optional `-prerelease` suffix (missing minor/patch
//! components default to 0, so `"1"` means `1.0.0`). A *range* is one or more comma-separated
//! clauses that must **all** match (AND); each clause is one of:
//!
//! | Clause | Matches |
//! |---|---|
//! | `*` (or empty) | every version |
//! | `=1.2.3` or bare `1.2.3` | exactly that version |
//! | `^1.2.3` | `>=1.2.3, <2.0.0` — and for `0.x`: `^0.2.3` is `>=0.2.3, <0.3.0`, `^0.0.3` is `>=0.0.3, <0.0.4` (cargo caret semantics) |
//! | `~1.2.3` | `>=1.2.3, <1.3.0` — a tilde allows patch-level changes (`~1.2` is `>=1.2.0, <1.3.0`) |
//! | `>=1.2.3`, `>1.2.3`, `<=1.2.3`, `<1.2.3` | the comparison itself |
//!
//! Pre-release ordering follows semver precedence (§11): a pre-release version sorts *below* its
//! release (`1.0.0-alpha < 1.0.0`). One deliberate simplification versus cargo: a range clause
//! compares by precedence alone and does not implement cargo's rule that a pre-release version
//! only satisfies a clause when that clause itself mentions a pre-release of the same
//! (major, minor, patch). Skill versions in this project are plain `x.y.z`; the simplification is
//! recorded here so no caller is surprised.

use std::fmt;

/// A parsed semantic version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// The `-prerelease` suffix without its leading dash, for example `alpha` or `rc.1`.
    pub pre: Option<String>,
}

impl Version {
    /// Parse `major.minor.patch[-pre]`; `None` when the string is not a version.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_string())),
            _ => (text, None),
        };
        let mut parts = core.split('.');
        let major: u64 = parts.next().and_then(|p| p.parse().ok())?;
        let minor: u64 = match parts.next() {
            Some(p) => p.parse().ok()?,
            None => 0,
        };
        let patch: u64 = match parts.next() {
            Some(p) => p.parse().ok()?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Version { major, minor, patch, pre })
    }

    /// Whether this version carries a pre-release suffix.
    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        self.major.cmp(&other.major).then_with(|| self.minor.cmp(&other.minor)).then_with(|| self.patch.cmp(&other.patch)).then_with(|| {
            match (&self.pre, &other.pre) {
                // A version without a pre-release outranks one with it (semver §11).
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_pre(a, b),
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Compare two pre-release suffixes per semver §11: dot-separated identifiers, numeric identifiers
/// compared numerically and below alphanumeric ones, longer sets of equal-prefix identifiers
/// winning.
fn compare_pre(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(nx), Ok(ny)) => nx.cmp(&ny),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// One clause of a dependency range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Constraint {
    /// `*`: every version matches.
    Any,
    /// `=x.y.z` or bare `x.y.z`.
    Exact(Version),
    /// `^x.y.z`: compatible change within the leftmost non-zero component.
    Caret(Version),
    /// `~x.y.z`: at least `x.y.z`, less than `x.(y+1).0`.
    Tilde(Version),
    Ge(Version),
    Gt(Version),
    Le(Version),
    Lt(Version),
}

impl Constraint {
    /// Parse a single clause (no commas).
    fn parse_clause(clause: &str) -> Option<Constraint> {
        let clause = clause.trim();
        if clause.is_empty() || clause == "*" {
            return Some(Constraint::Any);
        }
        let (op, rest) = if let Some(rest) = clause.strip_prefix(">=") {
            (">=", rest)
        } else if let Some(rest) = clause.strip_prefix("<=") {
            ("<=", rest)
        } else if let Some(rest) = clause.strip_prefix('^') {
            ("^", rest)
        } else if let Some(rest) = clause.strip_prefix('~') {
            ("~", rest)
        } else if let Some(rest) = clause.strip_prefix('>') {
            (">", rest)
        } else if let Some(rest) = clause.strip_prefix('<') {
            ("<", rest)
        } else if let Some(rest) = clause.strip_prefix('=') {
            ("=", rest)
        } else {
            ("=", clause)
        };
        let version = Version::parse(rest)?;
        Some(match op {
            ">=" => Constraint::Ge(version),
            "<=" => Constraint::Le(version),
            "^" => Constraint::Caret(version),
            "~" => Constraint::Tilde(version),
            ">" => Constraint::Gt(version),
            "<" => Constraint::Lt(version),
            _ => Constraint::Exact(version),
        })
    }

    /// Whether `version` satisfies this clause.
    pub fn matches(&self, version: &Version) -> bool {
        match self {
            Constraint::Any => true,
            Constraint::Exact(v) => version == v,
            Constraint::Ge(v) => version >= v,
            Constraint::Gt(v) => version > v,
            Constraint::Le(v) => version <= v,
            Constraint::Lt(v) => version < v,
            Constraint::Tilde(v) => version >= v && version.major == v.major && version.minor == v.minor,
            Constraint::Caret(v) => {
                if version < v {
                    return false;
                }
                // The upper bound moves past the leftmost non-zero component (cargo semantics).
                if v.major > 0 {
                    version.major == v.major
                } else if v.minor > 0 {
                    version.major == 0 && version.minor == v.minor
                } else {
                    version.major == 0 && version.minor == 0 && version.patch == v.patch
                }
            }
        }
    }

    /// The clause in its display form, for conflict messages.
    pub fn describe(&self) -> String {
        match self {
            Constraint::Any => "*".to_string(),
            Constraint::Exact(v) => format!("={v}"),
            Constraint::Ge(v) => format!(">={v}"),
            Constraint::Gt(v) => format!(">{v}"),
            Constraint::Le(v) => format!("<={v}"),
            Constraint::Lt(v) => format!("<{v}"),
            Constraint::Tilde(v) => format!("~{v}"),
            Constraint::Caret(v) => format!("^{v}"),
        }
    }
}

impl fmt::Display for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

/// A parsed dependency range: every clause must match (comma-separated AND).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range(Vec<Constraint>);

impl Range {
    /// Parse a range specification. `Err` carries the offending clause when any clause is not a
    /// supported form; callers refuse rather than guess.
    pub fn parse(spec: &str) -> Result<Range, String> {
        let mut clauses = Vec::new();
        for clause in spec.split(',') {
            match Constraint::parse_clause(clause) {
                Some(c) => clauses.push(c),
                None => return Err(format!("unsupported version constraint clause {clause:?}")),
            }
        }
        if clauses.is_empty() {
            clauses.push(Constraint::Any);
        }
        Ok(Range(clauses))
    }

    /// Whether `version` satisfies every clause.
    pub fn matches(&self, version: &Version) -> bool {
        self.0.iter().all(|c| c.matches(version))
    }

    /// Every clause, in order, for conflict reporting.
    pub fn clauses(&self) -> &[Constraint] {
        &self.0
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.0.iter().map(Constraint::describe).collect();
        f.write_str(&parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text:?} must parse"))
    }

    #[test]
    fn versions_parse_and_order_by_precedence() {
        assert_eq!(v("1.2.3"), Version { major: 1, minor: 2, patch: 3, pre: None });
        assert_eq!(v("1"), Version { major: 1, minor: 0, patch: 0, pre: None });
        assert_eq!(v("1.2"), Version { major: 1, minor: 2, patch: 0, pre: None });
        assert_eq!(v("1.0.0-alpha").to_string(), "1.0.0-alpha");
        assert!(v("1.0.0-alpha") < v("1.0.0"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-alpha.1") < v("1.0.0-beta"));
        assert!(v("1.0.0-1") < v("1.0.0-alpha"), "numeric identifiers sort below alphanumeric");
        assert!(Version::parse("not a version").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("").is_none());
    }

    #[test]
    fn ranges_match_their_clauses() {
        let caret = Range::parse("^1.2.3").unwrap();
        assert!(caret.matches(&v("1.2.3")));
        assert!(caret.matches(&v("1.9.0")));
        assert!(!caret.matches(&v("2.0.0")));
        assert!(!caret.matches(&v("1.2.2")));

        let caret0 = Range::parse("^0.2.3").unwrap();
        assert!(caret0.matches(&v("0.2.9")));
        assert!(!caret0.matches(&v("0.3.0")));
        let caret00 = Range::parse("^0.0.3").unwrap();
        assert!(caret00.matches(&v("0.0.3")));
        assert!(!caret00.matches(&v("0.0.4")));

        let tilde = Range::parse("~1.2.3").unwrap();
        assert!(tilde.matches(&v("1.2.9")));
        assert!(!tilde.matches(&v("1.3.0")));

        assert!(Range::parse("*").unwrap().matches(&v("9.9.9")));
        assert!(Range::parse("").unwrap().matches(&v("0.0.1")));
        assert!(Range::parse("=1.0.0").unwrap().matches(&v("1.0.0")));
        assert!(!Range::parse("=1.0.0").unwrap().matches(&v("1.0.1")));
        assert!(Range::parse(">=1.0,<2.0").unwrap().matches(&v("1.5.0")));
        assert!(!Range::parse(">=1.0,<2.0").unwrap().matches(&v("2.0.0")));
        assert!(Range::parse("1.0.0").unwrap().matches(&v("1.0.0")), "a bare version is exact");

        // Conflicting AND clauses: nothing satisfies both.
        let conflict = Range::parse("^1.0.0,^2.0.0").unwrap();
        assert!(!conflict.matches(&v("1.9.9")));
        assert!(!conflict.matches(&v("2.0.0")));

        assert!(Range::parse("nope ^").is_err(), "an unparseable clause is an error, not a match-all");
    }
}
