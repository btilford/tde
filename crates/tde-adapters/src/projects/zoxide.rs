//! zoxide: the directories you visit and how often, from `zoxide query --list --score`.

use std::io;

use crate::{AdapterError, Runner};

/// The most directories taken, highest score first.
pub const LIMIT: usize = 100;

/// Parse `zoxide query --list --score`: one `score path` per line, the score
/// right-aligned. Lines that are not that are skipped. Sorted by score, highest first.
pub fn parse(out: &str) -> Vec<(String, f64)> {
    let mut list: Vec<(String, f64)> = out
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let (score, path) = line.split_once(char::is_whitespace)?;
            let score: f64 = score.parse().ok()?;
            let path = path.trim_start();
            (score.is_finite() && path.starts_with('/')).then(|| (path.to_owned(), score))
        })
        .collect();
    list.sort_by(|a, b| b.1.total_cmp(&a.1));
    list
}

/// The top [`LIMIT`] directories zoxide knows. Empty when zoxide is not installed.
pub fn query(runner: &dyn Runner) -> Result<Vec<(String, f64)>, AdapterError> {
    let args = ["query", "--list", "--score"];
    match runner.stdout("zoxide", &args) {
        Ok(out) => {
            let mut list = parse(&out);
            list.truncate(LIMIT);
            Ok(list)
        }
        Err(AdapterError::Spawn { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(Vec::new())
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, FixtureRunner};

    const OUT: &str = "  12.5 /path/to/src/api\n 110.0 /path/to/src/web app\n   0.5 /path/to/old\nnot a line\n   3.0 relative/dir\n";

    #[test]
    fn parses_scores_and_paths_with_spaces_highest_first() {
        let list = parse(OUT);
        assert_eq!(
            list,
            [
                ("/path/to/src/web app".to_owned(), 110.0),
                ("/path/to/src/api".to_owned(), 12.5),
                ("/path/to/old".to_owned(), 0.5),
            ]
        );
    }

    #[test]
    fn asks_zoxide_with_score_and_list() {
        let r = FixtureRunner::new().with("zoxide query --list --score", CommandOutput::ok(OUT));
        assert_eq!(query(&r).expect("query").len(), 3);
    }

    #[test]
    fn zoxide_not_installed_is_no_directories_and_not_an_error() {
        assert_eq!(query(&FixtureRunner::new()).expect("quiet"), Vec::new());
    }

    #[test]
    fn a_failing_zoxide_is_an_error() {
        let r = FixtureRunner::new().with(
            "zoxide query --list --score",
            CommandOutput::failed(1, "no database"),
        );
        assert!(query(&r).is_err());
    }

    #[test]
    fn only_the_top_directories_are_kept() {
        let many: String = (0..LIMIT + 20)
            .map(|i| format!("{i}.0 /path/to/d{i}\n"))
            .collect();
        let r = FixtureRunner::new().with("zoxide query --list --score", CommandOutput::ok(many));
        let list = query(&r).expect("query");
        assert_eq!(list.len(), LIMIT);
        assert_eq!(list[0].0, format!("/path/to/d{}", LIMIT + 19));
    }
}
