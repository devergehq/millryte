//! For tests, where a file is a click. **Not a part of the library**, so that it cannot get into an app that we give out: `headless` takes this
//! file in, and the app does only in debug builds. `scripts/check-bundle.sh` looks for its words in both.

/// What is in it, once, and the file is gone. It is taken away first, and then read. The other way round, one that comes in between would be
/// deleted unread.
pub fn click_in(file: &std::path::Path) -> Option<String> {
    let mut taken = file.as_os_str().to_owned();
    taken.push(".taken");
    std::fs::rename(file, &taken).ok()?;
    let text = std::fs::read_to_string(&taken);
    let _ = std::fs::remove_file(&taken);
    // It was there, so nobody may think that there was no click.
    text.map_err(|e| millryte::tell!("millryte: the click in {} was lost: {e}", file.display()))
        .ok()
}
