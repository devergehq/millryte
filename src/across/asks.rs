//! What holds for a call on both Macs: how long its line may be, and what the names in it look like. The joined Mac leaves out or refuses
//! exactly what the one with the records would refuse.
//!
//! The launcher takes this file in, so it needs nothing but std.

/// The line of a call without its end, in bytes.
pub const LINE: usize = 1 << 20;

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
