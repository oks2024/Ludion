//! Whether a tool that derives a file may write it: the target is not one of its inputs, and what
//! already stands there is the tool's own.
//!
//! Plain answers, no diagnostics: each caller words its own refusal. [`without_missing_dots`] is
//! applied where an output path enters, [`same_file`] guards inputs, [`generated_from`] reads the
//! owner a text output records, and [`foreign_output`] covers outputs that cannot name one (an
//! image).

use std::io;
use std::path::{Component, Path, PathBuf};

/// `path` without each `name/..` whose `name` does not exist, and unchanged when there is none.
/// A write creates the missing folder, so until then a look through the written path finds nothing
/// where files stand. A `..` after anything that exists, a link included, is the system's to
/// resolve.
///
/// ```
/// use ludion_core::ownership::without_missing_dots;
/// use std::path::Path;
///
/// assert_eq!(
///     without_missing_dots(Path::new("no-such-dir/../a.yaml")),
///     Path::new("a.yaml")
/// );
/// assert_eq!(without_missing_dots(Path::new("../a.yaml")), Path::new("../a.yaml"));
/// ```
pub fn without_missing_dots(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    let mut folded = false;
    for component in path.components() {
        let missing = component == Component::ParentDir
            && matches!(clean.components().next_back(), Some(Component::Normal(_)))
            && clean
                .symlink_metadata()
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        if missing {
            clean.pop();
            folded = true;
        } else {
            clean.push(component);
        }
    }
    if !folded {
        return path.to_path_buf();
    }
    if clean.as_os_str().is_empty() {
        clean.push(".");
    }
    clean
}

/// Whether `a` and `b` name one file, existing or not: both resolve to the same path, or their
/// folders resolve to the same one and their names differ at most in ASCII case. Case is ignored on
/// every platform, so a run accepted on one machine is not destructive on another.
///
/// ```
/// use ludion_core::ownership::same_file;
/// use std::path::Path;
///
/// assert!(same_file(Path::new("a.yaml"), Path::new("./A.yaml")));
/// assert!(!same_file(Path::new("a.yaml"), Path::new("b.yaml")));
/// ```
pub fn same_file(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (a.canonicalize(), b.canonicalize())
        && a == b
    {
        return true;
    }
    match (a.file_name(), b.file_name()) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y) && folder(a) == folder(b),
        _ => false,
    }
}

/// The folder holding `path`: its nearest existing ancestor canonicalized, the rest folded as
/// written.
fn folder(path: &Path) -> PathBuf {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let absolute = std::path::absolute(parent).unwrap_or_else(|_| parent.to_path_buf());
    let (mut resolved, existing) = absolute
        .ancestors()
        .find_map(|dir| Some((dir.canonicalize().ok()?, dir)))
        .unwrap_or_else(|| (PathBuf::new(), Path::new("")));
    for component in absolute
        .strip_prefix(existing)
        .unwrap_or(&absolute)
        .components()
    {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved
}

/// The value of the first `generated_from:` line that starts at column 0, without its quotes. A line
/// scan, not a parse, so a hand-broken or half-merged output still names its owner; an indented key
/// belongs to something else.
///
/// ```
/// use ludion_core::ownership::generated_from;
///
/// assert_eq!(generated_from("format: 1\ngenerated_from: \"a.map.yaml\"\n"), Some("a.map.yaml"));
/// assert_eq!(generated_from("entities:\n  generated_from: a.map.yaml\n"), None);
/// ```
pub fn generated_from(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.strip_prefix("generated_from:"))
        .map(|value| value.trim_matches([' ', '\t', '\r', '"', '\'']))
}

/// The first of `outputs` that holds something other than the bytes about to be written there.
/// Nothing at the path, or those very bytes, is fine; a link leading nowhere is foreign.
///
/// # Errors
/// What stands at a path could not be read (a folder, a locked file): it may be anyone's.
///
/// ```
/// use ludion_core::ownership::foreign_output;
/// use std::path::Path;
///
/// let missing = Path::new("no-such-dir/sheet.png");
/// assert_eq!(foreign_output([(missing, &b"png"[..])]).unwrap(), None);
/// ```
pub fn foreign_output<'a>(
    outputs: impl IntoIterator<Item = (&'a Path, &'a [u8])>,
) -> io::Result<Option<PathBuf>> {
    for (path, bytes) in outputs {
        match std::fs::read(path) {
            Ok(existing) if existing == bytes => {}
            Ok(_) => return Ok(Some(path.to_path_buf())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(path) {
                    Ok(_) => return Ok(Some(path.to_path_buf())),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ludion-ownership-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_name_and_its_dots_go() {
        let dir = scratch("dots-missing");
        assert_eq!(
            without_missing_dots(&dir.join("gone/../a.yaml")),
            dir.join("a.yaml")
        );
        assert_eq!(
            without_missing_dots(&dir.join("one/two/../../a.yaml")),
            dir.join("a.yaml")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dots_after_what_exists_stay_as_written() {
        let dir = scratch("dots-existing");
        std::fs::create_dir(dir.join("here")).unwrap();
        for path in ["here/../a.yaml", "here/a.yaml"] {
            let path = dir.join(path);
            assert_eq!(without_missing_dots(&path).as_os_str(), path.as_os_str());
        }
        assert_eq!(
            without_missing_dots(&dir.join("here/gone/../../a.yaml")),
            dir.join("here/../a.yaml")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dots_after_a_link_are_not_folded() {
        let dir = scratch("dots-link");
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("link")).unwrap();
        let path = dir.join("link/../a.yaml");
        assert_eq!(without_missing_dots(&path), path);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn leading_dots_stay_and_nothing_left_is_the_current_folder() {
        for path in ["../a.yaml", "../../a.yaml", ""] {
            assert_eq!(without_missing_dots(Path::new(path)), Path::new(path));
        }
        assert_eq!(
            without_missing_dots(Path::new("../no-such-dir/..")),
            Path::new("..")
        );
        assert_eq!(
            without_missing_dots(Path::new("no-such-dir/..")),
            Path::new(".")
        );
    }

    #[test]
    fn names_differing_in_case_are_one_file_present_or_not() {
        let dir = scratch("case");
        assert!(same_file(&dir.join("ship.png"), &dir.join("Ship.PNG")));
        std::fs::write(dir.join("Ship.png"), "x").unwrap();
        assert!(same_file(&dir.join("ship.png"), &dir.join("Ship.png")));
        assert!(!same_file(&dir.join("ship.png"), &dir.join("shop.png")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_parent_is_compared_as_written() {
        let dir = scratch("missing-parent");
        assert!(same_file(
            &dir.join("new/a.yaml"),
            &dir.join("new/sub/../a.yaml")
        ));
        assert!(!same_file(&dir.join("new/a.yaml"), &dir.join("a.yaml")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bare_name_and_a_dot_slash_name_are_one_file() {
        assert!(same_file(Path::new("a.yaml"), Path::new("./a.yaml")));
        let here = std::env::current_dir().unwrap();
        assert!(same_file(Path::new("a.yaml"), &here.join("a.yaml")));
    }

    #[test]
    fn the_owner_is_read_without_its_quotes_and_line_ending() {
        assert_eq!(
            generated_from("name: x\r\ngenerated_from: 'a.map.yaml --seed 3'\r\n"),
            Some("a.map.yaml --seed 3")
        );
        assert_eq!(generated_from("generated_from: \"a.yaml\""), Some("a.yaml"));
    }

    #[test]
    fn an_indented_key_names_no_owner() {
        assert_eq!(generated_from("a:\n  generated_from: x\n"), None);
    }

    #[test]
    fn merge_markers_do_not_hide_the_owner() {
        let text = "<<<<<<< ours\ngenerated_from: a.map.yaml\n=======\n>>>>>>> theirs\n";
        assert_eq!(generated_from(text), Some("a.map.yaml"));
    }

    #[test]
    fn only_other_bytes_are_foreign() {
        let dir = scratch("bytes");
        let path = dir.join("a.png");
        let ask = |path: &Path| foreign_output([(path, &b"new"[..])]).unwrap();
        assert_eq!(ask(&path), None, "missing");
        std::fs::write(&path, "new").unwrap();
        assert_eq!(ask(&path), None, "equal");
        std::fs::write(&path, "old").unwrap();
        assert_eq!(ask(&path), Some(path.clone()), "different");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_foreign() {
        let dir = scratch("dangling");
        let link = dir.join("a.png");
        std::os::unix::fs::symlink(dir.join("gone"), &link).unwrap();
        assert_eq!(
            foreign_output([(link.as_path(), &b"new"[..])]).unwrap(),
            Some(link.clone())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_at_the_path_is_an_error() {
        let dir = scratch("folder");
        assert!(foreign_output([(dir.as_path(), &b"new"[..])]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
