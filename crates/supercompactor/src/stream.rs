//! What was added to the logs of a store's branch, commit by commit. That's what a program reads
//! to get each record once.
//!
//! Logs are only ever added to. So each version of one is the start of the latest, and what a
//! commit added is between the ends of two versions. Nothing but the latest has to be read.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::ops::Range;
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

/// A log, and what the commits that are read did to it.
struct History<'a> {
    /// What it's called in an error, such as `alpha/log.jsonl on main`.
    log: Arc<str>,

    /// What the last of the commits left in it.
    contents: Vec<u8>,

    /// Each of them changed what the one before it left.
    changes: Vec<&'a Change>,
}

impl History<'_> {
    /// The part that a commit added, which ends at byte `end`, if it did nothing else to the log.
    /// Before the commit, the log had this ID and this size, or there was none.
    fn added(&self, before: Option<(&str, usize)>, end: usize) -> Option<Range<usize>> {
        let (id, start) = before.unwrap_or_default();
        let earlier = self.contents[..end].get(..start)?;

        // Adding to half a line changes it.
        let is_whole = earlier.is_empty() || earlier.ends_with(b"\n");

        (is_whole && (before.is_none() || git::is_file(id, earlier))).then_some(start..end)
    }

    /// The part that each of the commits added. `sizes` has the size of every version, by ID.
    fn parts(
        &self,
        sizes: &BTreeMap<&str, usize>,
    ) -> Result<VecDeque<Range<usize>>, UnreadableStream> {
        let mut parts = VecDeque::new();
        let mut end = self.contents.len();

        // The last one first. No version from before a log was rewritten is the start of this
        // one, so that's how to find the commit that did it.
        for change in self.changes.iter().rev() {
            let before = match change.before.as_deref() {
                None => None,
                Some(id) => {
                    let size = sizes.get(id);

                    Some((
                        id,
                        *size.ok_or_else(|| UnreadableStream::Lost(Arc::clone(&self.log)))?,
                    ))
                }
            };

            let part = self
                .added(before, end)
                .ok_or_else(|| UnreadableStream::Rewritten {
                    commit: Arc::clone(&change.commit),
                    log: change.path.clone(),
                })?;

            end = part.start;
            parts.push_front(part);
        }

        Ok(parts)
    }

    /// The lines that each of the commits added. `sizes` has the size of every version, by ID.
    fn lines(
        &self,
        sizes: &BTreeMap<&str, usize>,
    ) -> Result<VecDeque<Vec<LogLine>>, UnreadableStream> {
        let count = |part: &[u8]| part.iter().filter(|&&byte| byte == b'\n').count();

        let parts = self.parts(sizes)?;
        let start = parts.front().map_or(0, |part| part.start);
        let mut first = 1 + count(&self.contents[..start]);

        parts
            .into_iter()
            .map(|part| {
                let part = &self.contents[part];
                let lines = log::lines(&self.log, first, part).collect::<Result<_, _>>();

                first += count(part);

                lines.map_err(UnreadableStream::NotAnObject)
            })
            .collect()
    }
}

/// The history of each log that `changes` are to, by path.
fn histories<'a>(
    git: &Git,
    branch: &str,
    changes: &'a [Change],
) -> Result<BTreeMap<&'a str, History<'a>>, UnreadableStream> {
    let mut by_path: BTreeMap<&str, Vec<&Change>> = BTreeMap::new();

    for change in changes {
        by_path.entry(&change.path).or_default().push(change);
    }

    let latest = |changes: &[&Change]| changes.last().and_then(|change| change.after.clone());
    let ids: Vec<String> = by_path
        .values()
        .filter_map(|changes| latest(changes))
        .collect();
    let mut files = git.files_at(&ids)?.into_iter();

    by_path
        .into_iter()
        .map(|(path, changes)| {
            let log: Arc<str> = format!("{path} on {branch}").into();

            // A log that was deleted holds nothing.
            let contents = match latest(&changes) {
                Some(_) => files.next().flatten(),
                None => Some(Vec::new()),
            };

            let history = History {
                contents: contents.ok_or_else(|| UnreadableStream::Lost(Arc::clone(&log)))?,
                log,
                changes,
            };

            Ok((path, history))
        })
        .collect()
}

/// How large each version of a log that `changes` started from is, by ID, for those that git
/// still has.
fn sizes<'a>(git: &Git, changes: &'a [Change]) -> Result<BTreeMap<&'a str, usize>, GitError> {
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

/// What `work` gives for each of `items`, in their order, worked out on every core.
fn side_by_side<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let share = items.len().div_ceil(cores).max(1);
    let work = &work;

    std::thread::scope(|scope| {
        let threads: Vec<_> = items
            .chunks(share)
            .map(|items| scope.spawn(move || items.iter().map(work).collect::<Vec<R>>()))
            .collect();

        threads
            .into_iter()
            .flat_map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// The lines that `changes` added, in their order. They're what commits did to logs on the branch
/// called `branch`, each to what the one before it left.
pub(crate) fn read(
    git: &Git,
    branch: &str,
    changes: &[Change],
) -> Result<Vec<Entry>, UnreadableStream> {
    let sizes = self::sizes(git, changes)?;
    let histories = self::histories(git, branch, changes)?;

    let logs: Vec<&History<'_>> = histories.values().collect();
    let lines = side_by_side(&logs, |history| history.lines(&sizes));

    let mut lines: BTreeMap<&str, VecDeque<Vec<LogLine>>> = histories
        .keys()
        .zip(lines)
        .map(|(&path, lines)| Ok((path, lines?)))
        .collect::<Result<_, UnreadableStream>>()?;

    Ok(changes
        .iter()
        .flat_map(|change| {
            let added = lines
                .get_mut(change.path.as_str())
                .and_then(VecDeque::pop_front);

            added.unwrap_or_default().into_iter().map(|line| Entry {
                cursor: Arc::clone(&change.commit),
                line,
            })
        })
        .collect())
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

    /// What a merge brought in comes with the merge, even if it's in neither branch.
    #[test]
    fn read_gives_what_a_merge_added() {
        let repo = Repo::new();
        let first = commit(&repo, &["{\"a\":1}\n"]).remove(0);
        repo.git(&["checkout", "-q", "-b", "laptop"]);
        commit(
            &repo,
            &[
                "{\"a\":1}\n{\"a\":3}\n",
                "{\"a\":1}\n{\"a\":3}\n{\"a\":4}\n",
            ],
        );
        repo.git(&["checkout", "-q", "main"]);
        let second = commit(&repo, &["{\"a\":1}\n{\"a\":2}\n"]).remove(0);
        repo.git(&["merge", "-q", "-s", "ours", "--no-commit", "laptop"]);

        let merged = "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n{\"a\":4}\n";
        let merge = commit(&repo, &[merged]).remove(0);

        let added = [
            (second, r#"{"a":2}"#.to_owned()),
            (merge.clone(), r#"{"a":3}"#.to_owned()),
            (merge, r#"{"a":4}"#.to_owned()),
        ];

        assert_eq!(read(&repo, Some(&first)).unwrap(), added);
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
