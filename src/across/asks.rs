//! What holds for a call on both Macs: how long its line may be, and what the names in it look like. The joined Mac leaves out or refuses
//! exactly what the one with the records would refuse.
//!
//! The launcher takes this file in, so it needs nothing but std.

use std::collections::BTreeMap;

/// The line of a call without its end, in bytes.
pub const LINE: usize = 1 << 20;

/// The name of a file, part 6: how many bytes, and how many parts.
const NAME: (usize, usize) = (1024, 16);
/// What an export may have: files, and the folders that they are in.
const EXPORT: (usize, usize) = (1000, 2000);

/// One or more plain parts with `/` between them, and not too many. So it can only be inside the folder that it is put in.
pub fn can_be_a_name(name: &str) -> bool {
    let plain = |part: &str| !["", ".", ".."].contains(&part) && !part.contains(char::is_control);
    let (bytes, parts) = NAME;
    name.len() <= bytes && name.split('/').count() <= parts && name.split('/').all(plain)
}

/// The one folder that all these files of an export are in. `None` if they are no export: a name that cannot be used or begins with a dot, two
/// that are one for macOS, or too many. **Both Macs ask this**, the one that writes the folder in the end by itself.
///
/// Drafting Desk makes its names of letters, digits and `-`, and never of a title. So a part has only these, `_` and `.`: every disk keeps them
/// as they are, and none leaves one out or takes it for another, but for capitals.
pub fn one_folder<'a>(names: &[&'a str]) -> Option<&'a str> {
    let first = names.first()?.split('/').next()?;
    let (files, folders) = EXPORT;
    let dot = |name: &str| name.split('/').any(|part| part.starts_with('.'));
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    let good = |name: &&str| {
        can_be_a_name(name) && !dot(name) && name.chars().all(plain) && name.contains('/')
    };
    if names.len() > files || !names.iter().all(good) {
        return None;
    }
    // By the name that macOS compares: each folder as it is spelled, and `None` for a file.
    let mut all: BTreeMap<String, Option<&str>> = BTreeMap::new();
    for name in names {
        if name.split('/').next() != Some(first) {
            return None;
        }
        for (end, _) in name.match_indices('/') {
            let folder = Some(&name[..end]);
            if *all.entry(name[..end].to_lowercase()).or_insert(folder) != folder {
                return None;
            }
        }
        if all.insert(name.to_lowercase(), None).is_some() {
            return None;
        }
    }
    (all.len() - names.len() <= folders).then_some(first)
}

/// What a terminal obeys and does not show. Also those that turn the direction of the text round, end a line, or are not seen at all, so
/// that two names look the same. The two that join or part letters, U+200C and U+200D, are allowed: Persian names and many emoji have them.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// What the other Mac wrote for a person, on one line and without anything that a terminal obeys. The outputs of a tool are not touched.
pub fn shown(text: &str) -> String {
    let one_line = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    one_line.filter(|c| !hidden(*c)).collect()
}

/// Part 3 of docs/mac-agreement.md. The names of an agent are shown in terminals and on pages, and Allele's session is found by how its id
/// begins. So each has to look like one. What is wrong with this one, without the name itself: that could do in a terminal what it is
/// refused for.
pub fn wrong_with(what: &str, name: &str) -> Option<&'static str> {
    let begins_well = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    let of_an_id = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if name.len() > 255 {
        Some("is longer than 255 bytes")
    } else if name.contains(hidden) {
        Some("has a character that cannot be shown")
    } else if what == "project" && (name.contains('/') || name == "." || name == "..") {
        Some("is a path and not the name of a folder")
    } else if what == "session" && name.contains('/') {
        // A tool's store can have one between the Mac and the session. This would then be another Mac's agent.
        Some("has a \"/\"")
    } else if what == "workspace"
        && !(begins_well && (8..=64).contains(&name.len()) && name.bytes().all(of_an_id))
    {
        Some("is not 8 to 64 letters, digits and \"-\", beginning with a letter or digit")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_is_one_folder_of_plain_names() {
        assert_eq!(one_folder(&["bread/README.md"]), Some("bread"));
        let all = ["bread/README.md", "bread/sheets/a.md", "bread/sheets/b/c"];
        assert_eq!(one_folder(&all), Some("bread"));
        // As Drafting Desk makes them.
        let all = [
            "dev-1290-snooze/01-scope_and.md",
            "dev-1290-snooze/areas/rye-2.md",
            "dev-1290-snooze/package.json",
        ];
        assert_eq!(one_folder(&all), Some("dev-1290-snooze"));
        for bad in [
            &[][..],
            // Beside the folder, or in two.
            &["README.md"],
            &["a/x", "b/x"],
            &["a/x", "A/y"],
            &["a/x", "ab/x"],
            // Out of it.
            &["../x"],
            &["a/../x"],
            &["/a/x"],
            &["a//x"],
            &["a/"],
            &["a/x\n"],
            // Not seen by the user, or a repository of its own.
            &[".git/config"],
            &["a/.git/config"],
            &["a/\u{202e}dm.x"],
            &["a\u{200b}/x"],
            // Some disks leave these out, or have a second name for it.
            &["a/\u{200c}.git/config"],
            &["a/.g\u{200d}it/config"],
            &["\u{200c}.git/config"],
            &["a\u{200d}/x"],
            &["a/git~1/config"],
            // Not made by Drafting Desk.
            &["a/x y"],
            &["a/x:y"],
            &["a/\u{ff0e}git/config"],
            &["a/e\u{301}"],
            // One for macOS.
            &["a/x", "a/x"],
            &["a/x", "a/X"],
            &["a/é", "a/É"],
            &["a/b/x", "a/B/y"],
            // A file and a folder.
            &["a/b", "a/b/c"],
            &["a/b/c", "a/b"],
        ] {
            assert_eq!(one_folder(bad), None, "{bad:?}");
        }
        let long = format!("a/{}", "x".repeat(1023));
        assert_eq!(one_folder(&[&long]), None);
        assert_eq!(one_folder(&[&format!("a{}", "/x".repeat(16))]), None);
        let of = |n: usize, name: fn(usize) -> String| (0..n).map(name).collect::<Vec<_>>();
        let asks = |all: &[String]| {
            one_folder(&all.iter().map(String::as_str).collect::<Vec<_>>()).is_some()
        };
        assert!(asks(&of(1000, |n| format!("a/{n}"))));
        assert!(!asks(&of(1001, |n| format!("a/{n}"))));
        // With `a`, 2 folders for each and then 3.
        assert!(asks(&of(999, |n| format!("a/{n}/b/x"))));
        assert!(!asks(&of(700, |n| format!("a/{n}/b/c/x"))));
    }
}
