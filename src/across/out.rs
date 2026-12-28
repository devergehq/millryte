//! What an export has written into the folder of its call: part 6, "Out.".
//!
//! It goes back behind the answer, on the call's own stream, and is not kept. **Only plain files go, and only out of the one folder that the
//! fixed list allows.** A tool that writes something else has made no export.

use super::asks::{one_folder, LINE};
use super::check::{Sent, FILES};
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Result as Io, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Why there is nothing to send.
#[derive(Debug, PartialEq)]
pub(super) enum Wrong {
    /// So many bytes.
    TooLarge(u64),
    NoExport,
}

/// Where a file is, and what the line says of it: its name begins with the one folder.
pub(super) type Went = (PathBuf, Sent);

/// `which` is as in the list: `docs/desk/*`.
pub(super) fn collect(at: &Path, which: &str) -> Result<Vec<Went>, Wrong> {
    let mut place = at.to_owned();
    for part in which.trim_end_matches("/*").split('/') {
        // Nothing beside it either.
        match entries(&place).as_deref() {
            Ok([(name, about)]) if name == part && about.is_dir() => place.push(part),
            _ => return Err(Wrong::NoExport),
        }
    }
    let mut all = vec![];
    // As deep as a name may be, or a tool could keep this busy for good.
    below(&place, "", 16, &mut all).map_err(|_| Wrong::NoExport)?;
    let names: Vec<&str> = all.iter().map(|(_, f)| f.name.as_str()).collect();
    one_folder(&names).ok_or(Wrong::NoExport)?;
    // Another one could be empty.
    if entries(&place).map_or(0, |all| all.len()) != 1 {
        return Err(Wrong::NoExport);
    }
    let bytes = all.iter().map(|(_, f)| f.size).sum();
    if bytes > FILES.0 {
        return Err(Wrong::TooLarge(bytes));
    }
    // The line that names them has its limit, too, with some room for the rest of it.
    let line = serde_json::json!(all.iter().map(|(_, f)| f).collect::<Vec<_>>());
    if line.to_string().len() > LINE - 4096 {
        return Err(Wrong::NoExport);
    }
    Ok(all)
}

/// Sorted by their names. About a link it is what the link is.
fn entries(at: &Path) -> Io<Vec<(String, std::fs::Metadata)>> {
    let one = |e: Io<std::fs::DirEntry>| {
        let e = e?;
        let name = e.file_name().into_string();
        let name = name.map_err(|_| Error::from(ErrorKind::InvalidData))?;
        Ok((name, e.metadata()?))
    };
    // One more than there may be, to see that there are more.
    let all = std::fs::read_dir(at)?.take(2 * FILES.1 + 1).map(one);
    let mut all = all.collect::<Io<Vec<_>>>()?;
    all.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(all)
}

fn below(at: &Path, before: &str, deep: usize, all: &mut Vec<Went>) -> Io<()> {
    let no = || Error::from(ErrorKind::InvalidData);
    for (name, about) in entries(at)? {
        let (at, name) = (at.join(&name), format!("{before}{name}"));
        if about.is_dir() {
            let deeper = deep.checked_sub(1).ok_or_else(no)?;
            below(&at, &format!("{name}/"), deeper, all)?;
        } else if about.is_file() && all.len() < FILES.1 {
            let (size, modified) = (about.len(), about.mtime());
            all.push((
                at,
                Sent {
                    name,
                    size,
                    modified,
                },
            ));
        } else {
            return Err(no());
        }
    }
    Ok(())
}

/// The bytes of all, one after the other, as the line has announced them. After an error the stream must not be finished.
pub(super) fn send(all: &[Went], to: &mut impl Write) -> Io<()> {
    for (at, file) in all {
        let from: File = OpenOptions::new()
            .read(true)
            // Something else can be there by now.
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(at)?;
        if !from.metadata()?.is_file() {
            return Err(ErrorKind::InvalidData.into());
        }
        if std::io::copy(&mut from.take(file.size), to)? != file.size {
            return Err(ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn puts(at: &Path, name: &str, text: &str) {
        let at = at.join(name);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }

    fn collected(at: &Path) -> Result<Vec<String>, Wrong> {
        let all = collect(at, "docs/desk/*")?;
        Ok(all.into_iter().map(|(_, f)| f.name).collect())
    }

    #[test]
    fn the_files_of_the_one_folder_go_and_arrive_in_their_order() {
        let d = tempfile::tempdir().unwrap();
        puts(d.path(), "docs/desk/bread/README.md", "read");
        puts(d.path(), "docs/desk/bread/sheets/S-1.md", "sheet");
        puts(d.path(), "docs/desk/bread/empty", "");
        let names = ["bread/README.md", "bread/empty", "bread/sheets/S-1.md"];
        assert_eq!(collected(d.path()).unwrap(), names);
        let all = collect(d.path(), "docs/desk/*").unwrap();
        let mut sent = vec![];
        send(&all, &mut sent).unwrap();
        assert_eq!(sent, b"readsheet");
        // Something changes it on the way. Then nothing passes for a whole one.
        puts(d.path(), "docs/desk/bread/sheets/S-1.md", "she");
        assert!(send(&all, &mut vec![]).is_err());
        std::fs::remove_file(d.path().join("docs/desk/bread/sheets/S-1.md")).unwrap();
        let away = d.path().join("away");
        std::fs::write(&away, "other").unwrap();
        symlink(&away, d.path().join("docs/desk/bread/sheets/S-1.md")).unwrap();
        assert!(send(&all, &mut vec![]).is_err());
    }

    #[test]
    fn anything_else_is_no_export() {
        type Does = fn(&Path);
        let cases: [(&str, Does); 10] = [
            ("nothing", |_| {}),
            ("the place is empty", |d| {
                std::fs::create_dir_all(d.join("docs/desk")).unwrap()
            }),
            ("another place", |d| puts(d, "docs/solution/bread/a", "")),
            ("beside the place", |d| {
                puts(d, "docs/desk/bread/a", "");
                puts(d, "docs/x", "");
            }),
            ("two folders", |d| {
                puts(d, "docs/desk/bread/a", "");
                puts(d, "docs/desk/oven/a", "");
            }),
            ("an empty second one", |d| {
                puts(d, "docs/desk/bread/a", "");
                std::fs::create_dir(d.join("docs/desk/oven")).unwrap();
            }),
            ("a file in its place", |d| puts(d, "docs/desk/bread", "")),
            ("a link to a file", |d| {
                puts(d, "docs/desk/bread/a", "");
                symlink("/etc/hosts", d.join("docs/desk/bread/b")).unwrap();
            }),
            ("a link to a folder", |d| {
                puts(d, "away/a", "");
                std::fs::create_dir_all(d.join("docs/desk")).unwrap();
                symlink(d.join("away"), d.join("docs/desk/bread")).unwrap();
            }),
            ("a hidden name", |d| {
                puts(d, "docs/desk/bread/.git/config", "")
            }),
        ];
        for (what, does) in cases {
            let d = tempfile::tempdir().unwrap();
            does(d.path());
            assert_eq!(collected(d.path()), Err(Wrong::NoExport), "{what}");
        }
    }

    #[test]
    fn as_much_goes_as_a_call_may_have_and_no_more() {
        let d = tempfile::tempdir().unwrap();
        puts(d.path(), "docs/desk/bread/a", "x");
        let large = File::create(d.path().join("docs/desk/bread/large")).unwrap();
        large.set_len(FILES.0 - 1).unwrap();
        assert_eq!(collected(d.path()).unwrap().len(), 2);
        large.set_len(FILES.0).unwrap();
        let many = Err(Wrong::TooLarge(FILES.0 + 1));
        assert_eq!(collected(d.path()), many);
        large.set_len(0).unwrap();
        for n in 2..FILES.1 {
            puts(d.path(), &format!("docs/desk/bread/{n}"), "");
        }
        assert_eq!(collected(d.path()).unwrap().len(), FILES.1);
        puts(d.path(), "docs/desk/bread/one-more", "");
        assert_eq!(collected(d.path()), Err(Wrong::NoExport));
    }
}
