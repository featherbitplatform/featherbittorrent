//! The folders a person may pick, listed one way wherever featherbittorrent answers that question:
//! the server's `GET /api/v1/fs/list` and [`Command::ListDirs`](crate::client::Command::ListDirs) on a
//! person's own machine.
//!
//! This is the destination picker's data source, the list someone walks to choose where a torrent goes,
//! so it answers with what a picker needs and nothing else: folder names, sorted, no files, no sizes,
//! nothing hidden. Which folders may be named at all is the caller's: a server keeps
//! `server.allowed_roots` ([`Root::prepare`]), the local backend keeps its download folder and the
//! person's home directory ([`browse_paths`]). The desktop window-only engine can also use
//! [`machine_roots`], which adds the file system's own roots without writing them to the config. What a
//! listing then does with that list is decided here, once.
//!
//! Two spellings of every root are kept: as it was named, and canonicalised. A path is refused before the
//! file system is touched at all unless it is absolute, has no `..` in it and sits below a root in one of
//! those two spellings ([`inside_lexically`]) - the order fbt-api checks its own paths in, so nothing
//! dials this server or walks this file system towards something outside the library. Only then is the
//! path canonicalised, which is what resolves a symlink and lets the containment check refuse one that
//! leads out of every root. The same rule then applies to what a listing *contains*: a link inside a root
//! is offered only if wherever it points is inside a root too, because otherwise a picker could leave
//! through an alias one directory at a time and whatever handed it the way out would have looked like
//! part of the library. The answer reports the spelling that was asked for, not the resolved one: it is
//! the one the person typed, and the one that works when they ask again.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use directories::UserDirs;

use crate::engine::map::clean;

/// The most directories one listing reports. Enough to pick a folder from in any real library's tree,
/// and the reason a folder with half a million entries in it costs two thousand names rather than half a
/// million - whatever operating system this is running on, or whoever asked.
pub const MAX_DIRS: usize = 2_000;

/// One folder a listing may name, in both spellings it may be named in.
///
/// Both are needed because a path arrives in whichever spelling the person typed, and the two differ for
/// an ordinary folder on some platforms: on macOS `/var` is a link to `/private/var`, so a root below a
/// temp directory has two absolute spellings that are not prefixes of one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// As it was named: what `GET /api/v1/fs/roots` reports, what [`DirListing::roots`](crate::client::DirListing::roots)
    /// echoes back, and what a listing's own answer spells itself as.
    pub given: PathBuf,
    /// Its canonical form, with every symlink in it resolved: what containment is checked against, so a
    /// folder reached through a symlink alias of the root itself still answers to its own root. A folder
    /// that was never made keeps its own spelling here ([`browse_roots`]).
    pub canonical: PathBuf,
}

impl Root {
    /// The folders a server serves, as directories it can confine requests to: each one made if it is not
    /// there yet, then canonicalised.
    ///
    /// Making them is what lets an API name a folder before the first download has created it - fbt-api
    /// refuses to start with an allowed root that does not exist, and a destination picker whose root is
    /// missing has nothing to pick from. The `Err` is one line naming the folder and what stopped it, fit
    /// for a startup message: at this point nobody is talking to the server yet, so whoever started it is
    /// the one who has to act on it.
    pub fn prepare(configured: &[PathBuf]) -> Result<Vec<Root>, String> {
        let mut roots = Vec::with_capacity(configured.len());
        for given in configured {
            std::fs::create_dir_all(given).map_err(|problem| {
                format!(
                    "cannot create the allowed folder {} ({problem})",
                    clean(&given.to_string_lossy()),
                )
            })?;
            let canonical = given.canonicalize().map_err(|problem| {
                format!(
                    "cannot use the allowed folder {} ({problem})",
                    clean(&given.to_string_lossy()),
                )
            })?;
            roots.push(Root {
                given: given.clone(),
                canonical,
            });
        }
        Ok(roots)
    }
}

/// The person's home directory when the host has one, without reading or listing it.
pub fn home_dir() -> Option<PathBuf> {
    UserDirs::new().map(|dirs| dirs.home_dir().to_path_buf())
}

/// The folders a listing on this machine may name: the download folder this run saves to, and the
/// person's own home directory when their host has one.
///
/// Home is in the list because that is where everything else they own already is. This costs no directory
/// reads, so the backend's own thread may call it while everything that reads a directory happens on the
/// blocking task. A host with no home directory gets the download folder alone.
pub fn browse_paths(download_dir: &Path) -> Vec<PathBuf> {
    let mut given = vec![download_dir.to_path_buf()];
    if let Some(home) = home_dir() {
        // The same folder named twice would show up twice in the list someone picks from.
        if !given.contains(&home) {
            given.push(home);
        }
    }
    given
}

/// The folders the desktop window-only engine may name, in memory and without duplicates.
///
/// The download folder comes first even when it does not exist yet, because [`Root::prepare`] makes it.
/// Home and the file system's own roots come next, but only when they are existing directories. On Unix
/// the last root is `/`; on Windows every existing drive root from `A:\` to `Z:\` is considered. The
/// caller decides whether this wide list belongs to a window-only engine or to a server.
pub fn machine_roots(download_dir: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    let filesystem_roots: Vec<PathBuf> = (b'A'..=b'Z')
        .map(|letter| PathBuf::from(format!("{}:{}", letter as char, std::path::MAIN_SEPARATOR)))
        .collect();
    #[cfg(not(windows))]
    let filesystem_roots = vec![PathBuf::from("/")];
    machine_roots_from(download_dir, browse_paths(download_dir), filesystem_roots)
}

/// The same list with its candidates supplied, so tests can use scratch folders rather than the host's
/// home or file system roots. The download folder is the one candidate that need not exist.
fn machine_roots_from(
    download_dir: &Path,
    given: Vec<PathBuf>,
    filesystem_roots: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for candidate in given.into_iter().chain(filesystem_roots) {
        if (candidate == download_dir || candidate.is_dir()) && !roots.contains(&candidate) {
            roots.push(candidate);
        }
    }
    roots
}

/// The folders a listing browses on the machine it runs on, none of them made: each one in both
/// spellings, canonicalised where the file system can say what the folder points at and spelled as given
/// where it cannot.
///
/// A folder that is not there yet - the download folder before the first torrent has made it - stays in
/// the list, because a person picking somewhere to save still has to be told where their torrents go. It
/// confines nothing and hides nothing meanwhile: nothing below an absent folder resolves either, so its
/// own spelling is as far as containment can see. A server's roots are made first instead
/// ([`Root::prepare`]) because that is what its own API requires of them; browsing one's own machine has
/// no such requirement, and a command that only reports what is on disk should not go making folders.
pub fn browse_roots(given: &[PathBuf]) -> Vec<Root> {
    given
        .iter()
        .map(|given| Root {
            canonical: given.canonicalize().unwrap_or_else(|_| given.clone()),
            given: given.clone(),
        })
        .collect()
}

/// Whether `path` is absolute, has no `..` anywhere in it and lies below one of `roots` in either of its
/// spellings. Purely lexical: this is the guard that runs before anything on disk is looked at, and it is
/// part of [`list_dirs`] as well so that a caller cannot reach the file system by skipping it.
pub fn inside_lexically(roots: &[Root], path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|c| matches!(c, Component::ParentDir))
        && roots
            .iter()
            .any(|root| path.starts_with(&root.given) || path.starts_with(&root.canonical))
}

/// Whether `canonical`, a path the file system has already resolved, is inside one of `roots` by their
/// canonical spellings.
///
/// This is the comparison that cannot be fooled by a link: two paths that differ only in how they were
/// spelled compare equal once resolved. Every place that acts on a folder makes it once the links in the
/// path are followed - [`resolve_folder`] for a folder that is there, [`inside_roots`] for one that is
/// not yet, a listing for what it may name - so all of them refuse a link that leads out of every root
/// the same way, and there is one such comparison rather than a copy per caller.
pub fn inside_resolved(roots: &[Root], canonical: &Path) -> bool {
    roots
        .iter()
        .any(|root| canonical.starts_with(&root.canonical))
}

/// Whether `path` is inside one of `roots` once resolved, for the folder case [`resolve_folder`] cannot
/// answer: a path that is not there yet, which a settings change may name before anything has made it.
///
/// [`inside_lexically`] first - absolute, no `..`, below a root as spelled - and then the *deepest
/// ancestor of `path` that exists* is resolved and required to be inside a root
/// ([`inside_resolved`]). So a path that is not there yet is judged by the folder it would be made in,
/// which is the only thing on disk that can be checked, and a link anywhere above it that leads out is
/// what this refuses: asked as `<root>/out/new` where `<root>/out` is a link to `/etc`, the spelling is
/// below a root and the resolved ancestor is not, so the answer is no. A link that is there but cannot be
/// followed - a dangling one - is no folder to put anything in either, so it is refused rather than
/// stepped over.
///
/// This blocks: it asks the file system. Call it from a blocking thread when something else is waiting.
pub fn inside_roots(roots: &[Root], path: &Path) -> bool {
    if !inside_lexically(roots, path) {
        return false;
    }
    resolved_existing_ancestor(path).is_some_and(|resolved| inside_resolved(roots, &resolved))
}

/// The deepest ancestor of `path` - `path` itself included - that exists, resolved, or `None` when none
/// of them does or one of them is a link that cannot be followed. The walk up is what lets a path that is
/// not there yet be judged by the part of it that is.
fn resolved_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut candidate = path;
    loop {
        match candidate.canonicalize() {
            Ok(resolved) => return Some(resolved),
            // Nothing at this spelling: judge the folder above it instead. An entry that *is* there and
            // still resolves to nothing - a link whose target is gone - is not a folder to put anything
            // in, so the walk stops there rather than stepping over it.
            Err(problem) if problem.kind() == ErrorKind::NotFound => {
                if std::fs::symlink_metadata(candidate).is_ok() {
                    return None;
                }
                candidate = candidate.parent()?;
            }
            Err(_) => return None,
        }
    }
}

/// Why one folder could not be listed.
///
/// Each variant answers a different question, so each caller gives it the shape its own users read: the
/// server's route turns them into HTTP statuses and codes, the local backend puts the line this type
/// prints in [`DirListing::error`](crate::client::DirListing::error) beside the folder it failed on. Every
/// path in these lines went through `display_safe` on the way in, so they are fit to draw or to log as
/// they are.
#[derive(Debug, thiserror::Error)]
pub enum ListingError {
    /// Nothing is there: `404`.
    #[error("no folder {0}")]
    Missing(String),
    /// Not below any root - by its own spelling, or by where a link took it once that was resolved:
    /// `403 path_not_allowed`.
    #[error("{0} is outside the allowed folders")]
    Outside(String),
    /// A name no operating system could take: too long, reserved by this platform, a NUL in the middle.
    /// The request's mistake to fix, not this program's failure to answer: `400`.
    #[error("invalid path {0}")]
    Unusable(String),
    /// Something is there; it is not a folder, so nothing can be inside it: `400`.
    #[error("{0} is not a folder")]
    NotAFolder(String),
    /// Below a root and still refused: that is the file system's own answer to who may read it: `403`.
    #[error("{0} cannot be read")]
    ReadDenied(String),
    /// The resolved path could not be looked at: this program's problem, not the folder's: `500`.
    #[error("cannot check {shown} ({problem})")]
    CannotCheck { shown: String, problem: String },
    /// The folder is there and still could not be read: `500`.
    #[error("cannot read {shown} ({problem})")]
    CannotRead { shown: String, problem: String },
}

/// `path` resolved, every link in it followed, once it has been held to the rules a listing holds a path to:
/// absolute, no `..`, below a root as spelled ([`inside_lexically`]) and below a root again once resolved,
/// and a folder. This is the one place that decides whether a path names a folder inside the roots, so
/// that every route which acts on a folder - listing what is inside it, creating one inside it - answers
/// that question the same way and a link that leads out is refused by all of them.
///
/// A path outside every root is [`ListingError::Outside`], one that is not there is
/// [`ListingError::Missing`], one no operating system could take is [`ListingError::Unusable`] and one
/// that is not a folder is [`ListingError::NotAFolder`]. This blocks: it asks the file system.
pub fn resolve_folder(roots: &[Root], path: &Path) -> Result<PathBuf, ListingError> {
    let shown = clean(&path.to_string_lossy());
    // Lexical first, so a path any caller would refuse anyway costs a comparison and not a stat - and so
    // that `..` is refused before anything has followed it somewhere else.
    if !inside_lexically(roots, path) {
        return Err(ListingError::Outside(shown));
    }
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(problem) if problem.kind() == ErrorKind::NotFound => {
            return Err(ListingError::Missing(shown));
        }
        // A name the operating system will not take at all: too long, or on Windows one it has reserved
        // for something else. Said this way rather than per platform: a NUL byte, the case that arrives
        // most easily through a percent-decoded query, is refused by the route before it gets here
        // because not every platform reports it as this error.
        Err(problem) if problem.kind() == ErrorKind::InvalidInput => {
            return Err(ListingError::Unusable(shown));
        }
        Err(problem) => {
            return Err(ListingError::CannotCheck {
                shown,
                problem: problem.to_string(),
            });
        }
    };
    // The links are resolved now, so a folder reached through one that leads outside every root is
    // refused here although its spelling was inside: this is the check that cannot be fooled by an alias.
    if !inside_resolved(roots, &canonical) {
        return Err(ListingError::Outside(shown));
    }
    if !canonical.is_dir() {
        return Err(ListingError::NotAFolder(shown));
    }
    Ok(canonical)
}

/// The directories directly inside `path`, spelled as `path` was spelled.
///
/// Names come back cleaned for display and sorted, files and hidden entries (the dot convention, on every
/// platform) are left out, and at most [`MAX_DIRS`] names are reported - the alphabetically first ones,
/// so the same folder answers the same way twice rather than in whatever order the file system happened
/// to hand them out. A path outside every root is [`ListingError::Outside`], whether it got there by
/// `..`, by being somewhere else entirely, or by being a symlink that leads out; one that is not there is
/// [`ListingError::Missing`]; one that is not a folder, or that no operating system could take, is
/// [`ListingError::Unusable`] or [`ListingError::NotAFolder`].
///
/// This blocks: it reads a directory. Call it from a blocking thread ([`tokio::task::spawn_blocking`])
/// when something else is waiting on the answer.
pub fn list_dirs(roots: &[Root], path: &Path) -> Result<Vec<String>, ListingError> {
    let shown = clean(&path.to_string_lossy());
    let canonical = resolve_folder(roots, path)?;
    let entries = match std::fs::read_dir(&canonical) {
        Ok(entries) => entries,
        // Inside a root, and still refused: that is the file system's own answer to who may read it.
        Err(problem) if problem.kind() == ErrorKind::PermissionDenied => {
            return Err(ListingError::ReadDenied(shown));
        }
        // Removed between the check and the read.
        Err(problem) if problem.kind() == ErrorKind::NotFound => {
            return Err(ListingError::Missing(shown));
        }
        Err(problem) => {
            return Err(ListingError::CannotRead {
                shown,
                problem: problem.to_string(),
            });
        }
    };

    let mut dirs: BTreeSet<String> = BTreeSet::new();
    for entry in entries {
        // A folder changing shape while we read it: whatever this entry turned out not to be, the answer
        // is still a listing of what was there.
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || !listed_dir(roots, &entry) {
            // hidden, or not a folder this listing may name: neither is somewhere a torrent can go
            continue;
        }
        let shown = clean(&name);
        if dirs.len() < MAX_DIRS {
            dirs.insert(shown);
            continue;
        }
        // Full. What makes the cut now is whatever sorts before the largest name kept, which then leaves:
        // the alphabetically first `MAX_DIRS`, decided by their order and not by the order the folder
        // happened to hand them out, and bounded in memory however many entries are inside.
        let Some(largest) = dirs.iter().next_back().cloned() else {
            continue;
        };
        if shown < largest {
            dirs.remove(&largest);
            dirs.insert(shown);
        }
    }
    Ok(dirs.into_iter().collect())
}

/// Whether `entry` belongs in a listing: a folder, and one this listing may name.
///
/// `file_type` does not follow links on any platform, so an ordinary directory is decided without looking
/// at the disk again - and an ordinary directory inside a folder that has already been canonicalised
/// cannot lead anywhere else. A link is the interesting case: it belongs in the list only if wherever it
/// points is a folder inside one of `roots` too, which is the same rule the listing's own path is held
/// to. Without it a destination picker could leave a root one directory at a time - list the alias, step
/// into it, list what is behind it - and every answer would look like part of the library. A link that
/// resolves to nothing (dangling, or pointing through somewhere this program may not read) is left out:
/// it is not somewhere a torrent can go, whatever its spelling suggests.
fn listed_dir(roots: &[Root], entry: &std::fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(kind) if kind.is_dir() => true,
        Ok(kind) if !kind.is_symlink() => false,
        // A link, or a platform that will not say: ask the path, which resolves it.
        _ => match entry.path().canonicalize() {
            Ok(target) => target.is_dir() && inside_resolved(roots, &target),
            Err(_) => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Root, browse_roots, inside_lexically, inside_roots, list_dirs, machine_roots,
        machine_roots_from,
    };
    use crate::scratch::ScratchDir;
    use std::fs;
    use std::path::PathBuf;

    /// The wide list keeps its order, omits missing non-download folders and never repeats a folder.
    /// All candidates here are scratch paths; the host's home and `/` are only named by the public
    /// function's own smoke test below, never listed or written.
    #[test]
    fn machine_roots_orders_filters_and_deduplicates_candidates() {
        let dir = ScratchDir::new("fs_list_machine_roots");
        let download = dir.path().join("downloads");
        let home = dir.path().join("home");
        let existing_root = dir.path().join("existing-root");
        let missing_home = dir.path().join("missing-home");
        let missing_root = dir.path().join("missing-root");
        fs::create_dir_all(&home).expect("make the home candidate");
        fs::create_dir_all(&existing_root).expect("make the file system root candidate");

        let roots = machine_roots_from(
            &download,
            vec![
                download.clone(),
                home.clone(),
                missing_home.clone(),
                download.clone(),
            ],
            vec![existing_root.clone(), missing_root.clone(), home.clone()],
        );
        assert_eq!(roots, vec![download.clone(), home, existing_root]);
        assert!(!roots.contains(&missing_home));
        assert!(!roots.contains(&missing_root));
        assert!(
            !download.exists(),
            "the absent download folder is named without being made"
        );

        let duplicate = machine_roots_from(
            &download,
            vec![download.clone(), download.clone()],
            vec![download.clone()],
        );
        assert_eq!(
            duplicate,
            vec![download],
            "download equal to home appears once"
        );
    }

    /// The public function starts with the download folder and returns each candidate once. It only
    /// checks the host's home and file system roots with `is_dir`; no real directory is listed or written.
    #[test]
    fn machine_roots_starts_with_the_download_folder_without_duplicates() {
        let dir = ScratchDir::new("fs_list_machine_roots_public");
        let download = dir.path().join("downloads");
        let roots = machine_roots(&download);
        assert_eq!(roots.first(), Some(&download));
        let unique: std::collections::BTreeSet<_> = roots.iter().collect();
        assert_eq!(unique.len(), roots.len(), "no root is repeated: {roots:?}");

        #[cfg(not(windows))]
        if std::path::Path::new("/").is_dir() {
            assert_eq!(
                roots.last().map(PathBuf::as_path),
                Some(std::path::Path::new("/"))
            );
        }
    }

    /// The roots a person's own machine is browsed with, and the ones a server is started with, differ in
    /// one thing: browsing does not make anything. A download folder that no torrent has made yet is
    /// still where torrents go, so it stays in the list, and its own spelling is all containment has to
    /// go on - which is also what keeps a real folder's canonical form, the one a resolved path is
    /// compared against.
    #[test]
    fn browsing_keeps_what_is_there_and_tolerates_what_is_not() {
        let dir = ScratchDir::new("fs_list_browse_roots");
        let there = dir.path().join("downloads");
        let absent = dir.path().join("not-yet");
        fs::create_dir_all(&there).expect("make the folder");

        let roots = browse_roots(&[there.clone(), absent.clone()]);
        assert_eq!(roots.len(), 2, "naming two folders gives two roots");
        assert_eq!(roots[0].given, there, "the spelling asked for is kept");
        assert_eq!(
            roots[0].canonical,
            there.canonicalize().expect("the folder is there"),
            "and so is the form a resolved path has to match",
        );
        assert_eq!(roots[1].given, absent);
        assert_eq!(
            roots[1].canonical, absent,
            "a folder that is not there keeps its own spelling: nothing below it resolves either"
        );
        assert!(
            !absent.exists(),
            "and listing what is browsed does not make the folders it names"
        );

        // A server's roots are made first, because fbt-api will not start without them.
        let prepared = Root::prepare(&[dir.path().join("served")]).expect("make the served folder");
        assert!(
            dir.path().join("served").is_dir(),
            "preparing a folder is what puts it on disk"
        );
        assert_eq!(prepared[0].given, dir.path().join("served"));
    }

    /// `..` is refused by its spelling, before anything asks where it would have led: the guard is part
    /// of [`list_dirs`] and not only something callers remember to run first.
    #[test]
    fn a_path_that_walks_out_is_refused_before_the_disk_is_read() {
        let dir = ScratchDir::new("fs_list_lexical");
        let given = dir.path().join("root");
        fs::create_dir_all(given.join("alpha")).expect("make the root and a folder in it");
        let roots = browse_roots(std::slice::from_ref(&given));
        let canonical = given.canonicalize().expect("the root is there");

        for inside in [
            given.clone(),
            given.join("alpha"),
            canonical.join("alpha"),
            given.join("deep").join("deeper"),
        ] {
            assert!(
                inside_lexically(&roots, &inside),
                "{} is below the root",
                inside.display(),
            );
        }

        // `<root>/../root/alpha` ends up inside the root and is still refused: a listing answers for the
        // folder it was given, not for wherever that spelling happens to resolve.
        let walked_out = given.join("..").join("root").join("alpha");
        assert!(!inside_lexically(&roots, &walked_out));
        let problem =
            list_dirs(&roots, &walked_out).expect_err("`..` is refused however tidy it resolves");
        assert!(
            problem.to_string().contains("outside the allowed folders"),
            "the answer says which rule it broke: {problem}"
        );

        // Somewhere else entirely is the same answer, and a relative path is too: a listing does not
        // answer for whatever directory this program happened to be started in.
        assert!(list_dirs(&roots, &dir.path().join("outside")).is_err());
        assert!(list_dirs(&roots, PathBuf::from("alpha").as_path()).is_err());
    }

    /// A folder that is not there yet is judged by the deepest part of it that is, so a settings change
    /// may name a folder before anything has made it - and a link that leads out is refused even when the
    /// path continues past it into folders that do not exist.
    #[test]
    fn a_folder_that_is_not_there_yet_is_judged_by_the_part_that_is() {
        let dir = ScratchDir::new("fs_list_not_yet");
        let given = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir_all(given.join("alpha")).expect("make the root and a folder in it");
        fs::create_dir_all(&outside).expect("make a folder outside the root");
        let roots = browse_roots(std::slice::from_ref(&given));

        assert!(
            inside_roots(&roots, &given.join("alpha").join("deep").join("deeper")),
            "a folder below one that is there is inside the root",
        );
        assert!(
            !inside_roots(&roots, &outside.join("made-up")),
            "a folder below somewhere else is not",
        );
        assert!(
            !inside_roots(&roots, &given.join("..").join("outside")),
            "`..` is refused before anything is resolved",
        );

        // A link inside the root that leads out: the spelling is below the root, the resolved ancestor is
        // not, and a path that carries on past the link is refused for the same reason.
        #[cfg(unix)]
        {
            let link = given.join("out");
            std::os::unix::fs::symlink(&outside, &link).expect("a link that leads out of the root");
            assert!(
                !inside_roots(&roots, &link),
                "a link to somewhere else is not inside the root",
            );
            assert!(
                !inside_roots(&roots, &link.join("deeper")),
                "and neither is a folder named past it",
            );

            // A link whose target is gone is no folder to put anything in either.
            let dangling = given.join("gone");
            std::os::unix::fs::symlink(dir.path().join("never"), &dangling)
                .expect("a link to nothing");
            assert!(
                !inside_roots(&roots, &dangling),
                "a link that leads nowhere is not a folder to make anything in",
            );
        }
    }
}
