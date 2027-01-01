//! What was added to the logs of a store's branch, commit by commit. That's what a program reads
//! to get each record once.
//!
//! Logs are only ever added to. So each version of one is the start of the latest, and what a
//! commit added is between the ends of two versions. Nothing but the latest has to be read.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::git;
use crate::git::Change;
use crate::git::Git;
use crate::git::GitError;
use crate::log;
use crate::log::LinePlace;
use crate::log::LogLine;

/// Why there's no telling what was added.
#[derive(Debug, thiserror::Error)]
pub enum UnreadableStream {
    #[error("commit {commit} rewrote {log}; logs are append-only")]
    Rewritten { commit: Arc<str>, log: String },

    #[error("git can't read {0}")]
    Lost(Arc<str>),

    #[error("{0} isn't a JSON object")]
    NotAnObject(LinePlace),

    #[error(transparent)]
    Git(#[from] GitError),
}

/// A line that a commit added to a log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// The commit. Reading on from there leaves out everything that it added.
    pub cursor: Arc<str>,

    pub line: LogLine,
}

/// The size of every version of a log that a commit changed, by ID, for those that git still has.
type Sizes<'a> = BTreeMap<&'a str, usize>;

/// What one of the commits added to a log.
struct Addition<'a> {
    change: &'a Change,

    /// What the log is called in an error, such as `alpha/log.jsonl on main`.
    log: Arc<str>,

    /// The log as the commit left it, if neither it nor a later one did anything but add lines.
    contents: &'a [u8],

    /// How much of that was there before.
    start: usize,
}

impl Addition<'_> {
    /// Whether adding this is all that the commit did to the log.
    fn is_all(&self) -> bool {
        self.contents.get(..self.start).is_some_and(|before| {
            // Adding to half a line changes it.
            let is_whole = before.is_empty() || before.ends_with(b"\n");
            let id = self.change.before.as_deref();

            is_whole && id.is_none_or(|id| git::is_file(id, before))
        })
    }
}

/// The size of every version that `changes` started from.
fn sizes<'a>(git: &Git, changes: &'a [Change]) -> Result<Sizes<'a>, GitError> {
    let ids: Vec<&str> = changes
        .iter()
        .filter_map(|change| change.before.as_deref())
        .collect();

    let sizes = git.sizes(&ids)?;

    Ok(ids
        .into_iter()
        .zip(sizes)
        .filter_map(|(id, size)| Some((id, size?)))
        .collect())
}

/// What `changes` left in each log, by path, or `None` if git has lost it.
fn latest<'a>(
    git: &Git,
    changes: &'a [Change],
) -> Result<BTreeMap<&'a str, Option<Vec<u8>>>, GitError> {
    // A later change to a log takes the place of an earlier one.
    let ids: BTreeMap<&str, Option<&String>> = changes
        .iter()
        .map(|change| (change.path.as_str(), change.after.as_ref()))
        .collect();

    let names: Vec<String> = ids.values().copied().flatten().cloned().collect();
    let mut files = git.files_at(&names)?.into_iter();

    Ok(ids
        .into_iter()
        .map(|(path, id)| {
            // A log that was deleted holds nothing.
            let contents = match id {
                Some(_) => files.next().flatten(),
                None => Some(Vec::new()),
            };

            (path, contents)
        })
        .collect())
}

/// What each of `changes` added, given what they left in each log in the end.
fn additions<'a>(
    branch: &str,
    changes: &'a [Change],
    sizes: &Sizes<'_>,
    latest: &'a BTreeMap<&str, Option<Vec<u8>>>,
) -> Result<Vec<Addition<'a>>, UnreadableStream> {
    // The part of each log that comes before what has been gone through.
    let mut rest: BTreeMap<&str, &[u8]> = BTreeMap::new();

    // The last one first, as each ends where the next one starts.
    let mut additions: Vec<Addition<'_>> = changes
        .iter()
        .rev()
        .map(|change| {
            let path = change.path.as_str();
            let log: Arc<str> = format!("{path} on {branch}").into();
            let lost = || UnreadableStream::Lost(Arc::clone(&log));

            let start = match &change.before {
                Some(id) => *sizes.get(id.as_str()).ok_or_else(lost)?,
                None => 0,
            };

            let contents = match rest.get(path) {
                Some(contents) => contents,
                None => latest
                    .get(path)
                    .and_then(Option::as_deref)
                    .ok_or_else(lost)?,
            };

            rest.insert(path, contents.get(..start).unwrap_or(contents));

            Ok(Addition {
                change,
                log,
                contents,
                start,
            })
        })
        .collect::<Result<_, UnreadableStream>>()?;

    additions.reverse();

    Ok(additions)
}

/// Fails if one of `additions` isn't all that its commit did. Every core works on it, as each
/// version of a log has to be read from its start.
fn check(additions: &[Addition<'_>]) -> Result<(), UnreadableStream> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);

    let last = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..cores)
            .map(|core| {
                // Later versions are longer, so each core takes some from everywhere.
                let mut share = additions.iter().enumerate().skip(core).step_by(cores).rev();

                scope.spawn(move || share.find(|(_, addition)| !addition.is_all()))
            })
            .collect();

        threads
            .into_iter()
            .filter_map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .max_by_key(|&(i, _)| i)
    });

    match last {
        // What came after the last one can be read, so that's the one to name.
        Some((_, Addition { change, .. })) => Err(UnreadableStream::Rewritten {
            commit: Arc::clone(&change.commit),
            log: change.path.clone(),
        }),

        None => Ok(()),
    }
}

/// How many lines end in this part of a log.
fn count_lines(part: &[u8]) -> usize {
    part.iter().filter(|&&byte| byte == b'\n').count()
}

/// The lines that `changes` added, in their order. They're what commits did to logs on the branch
/// called `branch`, each to what the one before it left.
pub(crate) fn read(
    git: &Git,
    branch: &str,
    changes: &[Change],
) -> Result<Vec<Entry>, UnreadableStream> {
    let sizes = self::sizes(git, changes)?;
    let latest = self::latest(git, changes)?;
    let additions = self::additions(branch, changes, &sizes, &latest)?;

    check(&additions)?;

    let mut entries = Vec::new();

    // The number of the next line of each log.
    let mut next: BTreeMap<&str, usize> = BTreeMap::new();

    for addition in &additions {
        let (before, added) = addition.contents.split_at(addition.start);
        let first = next
            .entry(&addition.change.path)
            .or_insert_with(|| 1 + count_lines(before));

        for line in log::lines(&addition.log, *first, added) {
            entries.push(Entry {
                cursor: Arc::clone(&addition.change.commit),
                line: line.map_err(UnreadableStream::NotAnObject)?,
            });
        }

        *first += count_lines(added);
    }

    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::store::Query;
    use crate::store::Store;
    use crate::store::StoreError;
    use crate::testing::Repo;

    const LOG: &str = "alpha/log.jsonl";

    /// The cursor and the text of each line added after `since`, or else of each line.
    fn read(repo: &Repo, since: Option<&str>) -> Result<Vec<(String, String)>, StoreError> {
        let entries = Store::open(repo.path())?.read(Query {
            since,
            ..Query::default()
        })?;

        Ok(entries
            .into_iter()
            .map(|entry| {
                let text = String::from_utf8(entry.line.text).unwrap();

                (entry.cursor.to_string(), text)
            })
            .collect())
    }

    /// Whether that failed as a log was rewritten.
    fn is_rewritten(repo: &Repo, since: Option<&str>) -> bool {
        matches!(
            read(repo, since),
            Err(StoreError::Stream(UnreadableStream::Rewritten { .. }))
        )
    }

    /// Commits a log that holds each of `versions` in turn, and gives the commits. In an empty
    /// one's place, the log is deleted.
    fn commit(repo: &Repo, versions: &[&str]) -> Vec<String> {
        versions
            .iter()
            .map(|version| {
                if version.is_empty() {
                    repo.git(&["rm", "-q", LOG]);
                    repo.git(&["commit", "-q", "-m", "Delete a log"]);

                    repo.git(&["rev-parse", "HEAD"])
                } else {
                    repo.commit(LOG, version)
                }
            })
            .collect()
    }

    /// Whatever a commit did but add lines, it's named, and what came after it can be read.
    #[test]
    fn read_names_the_commit_that_rewrote_a_log() {
        let rewritten = [
            "{\"a\":1}\n",
            "{\"a\":1}\n{\"a\":3}\n",
            "{\"a\":9}\n{\"a\":2}\n{\"a\":3}\n",
            "{\"a\":2}\n{\"a\":1}\n{\"a\":3}\n",
            "{\"a\":0}\n{\"a\":1}\n{\"a\":2}\n",
            "",
        ];

        for version in rewritten {
            let repo = Repo::new();
            let commits = commit(&repo, &["{\"a\":1}\n", "{\"a\":1}\n{\"a\":2}\n", version]);
            let after = commit(&repo, &[&format!("{version}{{\"a\":4}}\n")]);

            for since in [None, Some(&commits[0]), Some(&commits[1])] {
                let failed = read(&repo, since.map(String::as_str)).unwrap_err();

                assert_eq!(
                    failed.to_string(),
                    format!(
                        "commit {} rewrote alpha/log.jsonl; logs are append-only",
                        commits[2]
                    ),
                    "{version}"
                );
            }

            assert_eq!(
                read(&repo, Some(&commits[2])).unwrap(),
                [(after[0].clone(), r#"{"a":4}"#.to_owned())],
                "{version}"
            );
        }
    }

    #[test]
    fn read_fails_if_the_last_commit_rewrote_a_log() {
        for version in ["{\"a\":2}\n", "{\"a\"", "{\"a\":1}", ""] {
            let repo = Repo::new();
            commit(&repo, &["{\"a\":1}\n", version]);

            assert!(is_rewritten(&repo, None), "{version}");
        }
    }

    #[test]
    fn read_fails_if_a_log_lost_lines_that_came_back() {
        let repo = Repo::new();
        let whole = "{\"a\":1}\n{\"a\":2}\n";
        let commits = commit(&repo, &[whole, "{\"a\":1}\n", whole]);

        assert!(is_rewritten(&repo, None));
        assert!(is_rewritten(&repo, Some(&commits[0])));
        assert_eq!(
            read(&repo, Some(&commits[1])).unwrap(),
            [(commits[2].clone(), r#"{"a":2}"#.to_owned())]
        );
    }

    /// Something added to half a line makes another line of it.
    #[test]
    fn read_takes_half_a_line_as_it_is_until_its_changed() {
        let repo = Repo::new();
        let half = commit(&repo, &["{\"a\":1}"]);

        assert_eq!(
            read(&repo, None).unwrap(),
            [(half[0].clone(), r#"{"a":1}"#.to_owned())]
        );

        commit(&repo, &["{\"a\":1}\n{\"a\":2}\n"]);

        for since in [None, Some(half[0].as_str())] {
            assert!(is_rewritten(&repo, since), "{since:?}");
        }
    }

    #[test]
    fn read_names_a_line_that_isnt_an_object() {
        for line in ["[1]", "{\"a\":", "{\"a\":\"\0\"}", "\r"] {
            let repo = Repo::new();
            let commits = commit(&repo, &["{\"a\":1}\n", &format!("{{\"a\":1}}\n\n{line}\n")]);

            for since in [None, Some(commits[0].as_str())] {
                let failed = read(&repo, since).unwrap_err();

                assert_eq!(
                    failed.to_string(),
                    "line 3 of alpha/log.jsonl on main isn't a JSON object",
                    "{line:?}"
                );
            }
        }
    }

    /// No version goes unchecked, however many there are.
    #[test]
    fn read_names_the_last_of_many_rewrites() {
        let repo = Repo::new();
        let count = 2 * std::thread::available_parallelism().map_or(1, usize::from) + 1;
        let versions: Vec<String> = (0..count).map(|i| format!("{{\"a\":{i}}}\n")).collect();
        let versions: Vec<&str> = versions.iter().map(String::as_str).collect();
        let commits = commit(&repo, &versions);
        let (last, before) = commits.split_last().unwrap();

        for since in &before[count / 2 - 1..] {
            let failed = read(&repo, Some(since)).unwrap_err().to_string();

            assert!(failed.starts_with(&format!("commit {last} ")), "{failed}");
        }

        assert_eq!(read(&repo, Some(last)).unwrap(), []);
        assert!(is_rewritten(&repo, None));
    }

    /// The last one to rewrite any log is named, as all of them can be read after that.
    #[test]
    fn read_names_the_last_commit_that_rewrote_any_log() {
        let repo = Repo::new();
        let other = "beta/log.jsonl";
        commit(&repo, &["{\"a\":1}\n", "{\"a\":2}\n"]);
        repo.commit(other, "{\"b\":1}\n");
        let last = repo.commit(other, "{\"b\":2}\n");
        let next = commit(&repo, &["{\"a\":2}\n{\"a\":3}\n"]).remove(0);

        let failed = read(&repo, None).unwrap_err().to_string();

        assert!(failed.starts_with(&format!("commit {last} ")), "{failed}");
        assert_eq!(
            read(&repo, Some(&last)).unwrap(),
            [(next, r#"{"a":3}"#.to_owned())]
        );
    }

    /// What a merge brought in comes with the merge, even if it's in neither branch.
    #[test]
    fn read_gives_what_a_merge_added() {
        let repo = Repo::new();
        let first = commit(&repo, &["{\"a\":1}\n"]).remove(0);
        repo.git(&["checkout", "-q", "-b", "laptop"]);
        let merged = commit(
            &repo,
            &[
                "{\"a\":1}\n{\"a\":3}\n",
                "{\"a\":1}\n{\"a\":3}\n{\"a\":4}\n",
            ],
        );
        repo.git(&["checkout", "-q", "main"]);
        let second = commit(&repo, &["{\"a\":1}\n{\"a\":2}\n"]).remove(0);
        repo.git(&["merge", "-q", "-s", "ours", "--no-commit", "laptop"]);

        let whole = "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n{\"a\":4}\n";
        let merge = commit(&repo, &[whole]).remove(0);

        let added = [
            (second.clone(), r#"{"a":2}"#.to_owned()),
            (merge.clone(), r#"{"a":3}"#.to_owned()),
            (merge, r#"{"a":4}"#.to_owned()),
        ];

        assert_eq!(read(&repo, Some(&first)).unwrap(), added);
        assert_eq!(read(&repo, Some(&second)).unwrap(), added[1..]);

        // A reader that's at one of these hasn't had what the branch had before the merge.
        for since in &merged {
            let failed = read(&repo, Some(since));

            assert!(
                matches!(failed, Err(StoreError::NotACursor { .. })),
                "{failed:?}"
            );
        }
    }

    /// Git still lists a commit that it has lost, if it noted it down in its commit-graph.
    #[test]
    fn read_fails_if_git_has_lost_a_commit() {
        for with_graph in [false, true] {
            for lost in 0..3 {
                let repo = Repo::new();
                let commits = commit(
                    &repo,
                    &[
                        "{\"a\":1}\n",
                        "{\"a\":1}\n{\"a\":2}\n",
                        "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n",
                    ],
                );

                if with_graph {
                    repo.git(&["commit-graph", "write", "--reachable"]);
                }

                repo.lose(&commits[lost]);

                let failed = read(&repo, None);

                assert!(failed.is_err(), "{with_graph} {lost}: {failed:?}");

                if lost == 1 {
                    let failed = read(&repo, Some(&commits[0]));

                    assert!(failed.is_err(), "{with_graph} {lost}: {failed:?}");
                }
            }
        }
    }

    #[test]
    fn read_tells_which_log_git_has_lost() {
        for lost in ["HEAD", "HEAD~1"] {
            let repo = Repo::new();
            commit(&repo, &["{\"a\":1}\n", "{\"a\":1}\n{\"a\":2}\n"]);
            repo.lose(&format!("{lost}:{LOG}"));

            let failed = read(&repo, None).unwrap_err();

            assert_eq!(
                failed.to_string(),
                "git can't read alpha/log.jsonl on main",
                "{lost}"
            );
        }
    }

    /// Git has what another log says under this one's ID, and doesn't notice.
    #[test]
    fn read_fails_if_a_log_isnt_what_its_id_says() {
        for swapped in ["HEAD", "HEAD~1"] {
            let repo = Repo::new();
            repo.commit("other", "{\"a\":1}\n{\"a\":9}\n");
            commit(&repo, &["{\"a\":1}\n", "{\"a\":1}\n{\"a\":2}\n"]);
            repo.swap(&format!("{swapped}:{LOG}"), "HEAD:other");

            let failed = read(&repo, None);

            assert!(failed.is_err(), "{swapped}: {failed:?}");
        }
    }

    #[test]
    fn read_works_on_a_repo_with_longer_ids() {
        let repo = Repo::with(&["--object-format=sha256"]);
        let commits = commit(&repo, &["{\"a\":1}\n", "{\"a\":1}\n{\"a\":2}\n"]);

        assert_eq!(
            read(&repo, Some(&commits[0])).unwrap(),
            [(commits[1].clone(), r#"{"a":2}"#.to_owned())]
        );

        commit(&repo, &["{\"a\":9}\n{\"a\":2}\n"]);

        assert!(is_rewritten(&repo, Some(&commits[0])));
    }
}
