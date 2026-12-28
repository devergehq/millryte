//! Which pictures an agent tool may send from a joined Mac. The cases are in figures/cases.json, and Drafting Desk tests its own rule with
//! them, too.

#[path = "../src/bin/launcher/figures.rs"]
mod figures;

use figures::{read_while, Places, Step, MOST};
use serde_json::Value;
use std::path::Path;

fn png(of: u8, bytes: usize) -> Vec<u8> {
    let mut all = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut part = |name: &[u8], holds: &[u8]| {
        all.extend((holds.len() as u32).to_be_bytes());
        all.extend(name);
        all.extend(holds);
        all.extend([0; 4]);
    };
    part(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    part(b"IDAT", &vec![of; bytes]);
    part(b"IEND", &[]);
    all
}

fn holds(what: &str) -> Vec<u8> {
    match what {
        "png" => png(1, 9),
        "other png" => png(2, 9),
        "large png" => png(1, MOST),
        "text" => b"a secret".into(),
        "nothing" => vec![],
        "begins like a png" => b"\x89PNG\r\n\x1a\na secret".into(),
        "png and text" => [png(1, 9), b"a secret".into()].concat(),
        other => panic!("no content {other}"),
    }
}

/// Puts it there. What is in its place already is moved away first, as by a program that exchanges them.
fn make(root: &Path, this: &Value) {
    let text = |k: &str| this[k].as_str();
    let at = root.join(text("file").or(text("link")).expect("a file or a link"));
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    if at.symlink_metadata().is_ok() {
        std::fs::rename(&at, root.join("was")).unwrap();
    }
    match text("to") {
        Some(to) => std::os::unix::fs::symlink(root.join(to), at).unwrap(),
        None => std::fs::write(at, holds(text("holds").unwrap_or("png"))).unwrap(),
    }
}

#[test]
fn a_picture_is_sent_from_the_allowed_places_only() {
    let all: Value = serde_json::from_str(include_str!("figures/cases.json")).unwrap();
    let cases = all["cases"].as_array().unwrap();
    assert!(cases.len() >= 40, "{}", cases.len());
    let mut wrong = vec![];
    for case in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let text = |k: &str, or| case[k].as_str().unwrap_or(or).to_string();
        let places = Places {
            folder: root.join(text("works_in", "home/work")),
            home: Some(root.join("home")),
            temporary: vec![root.join(text("temporary", "tmp"))],
        };
        for folder in [&places.folder, &root.join("home"), &root.join("tmp")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for this in case["make"].as_array().unwrap() {
            make(&root, this);
        }
        // Not joined as parts, so that `..` stays in it.
        let mut path = format!("{}/{}", root.display(), text("path", ""));
        if case["relative"] == true {
            path = format!("{}{}", "../".repeat(64), &path[1..]);
        }
        let got = read_while(&path, &places, |step| {
            let now = match step {
                Step::Looked => &case["looked"],
                Step::Opened => &case["opened"],
            };
            if !now.is_null() {
                make(&root, now);
            }
        });
        let right = match (&got, case["is"].as_str().unwrap()) {
            (Ok(bytes), "read") => case["gives"].as_str().is_none_or(|g| *bytes == holds(g)),
            // Whoever asks hears which one it was, and never what is in it.
            (Err(why), "refused") => why.contains(&path) && !why.contains("a secret"),
            _ => false,
        };
        if !right {
            wrong.push(format!("{}: {:?}", case["name"], got.map(|b| b.len())));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// With a text for each that says what is wrong.
#[test]
fn one_that_is_too_large_and_one_that_is_no_file_say_so_and_nobody_waits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("large.png"), holds("large png")).unwrap();
    std::fs::create_dir(root.join("folder.png")).unwrap();
    let pipe = std::ffi::CString::new(root.join("pipe.png").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let places = Places {
        folder: root.join("work"),
        home: Some(root.join("home")),
        temporary: vec![root.clone()],
    };
    for (name, says) in [
        ("large.png", "is larger than 8 MiB"),
        ("folder.png", "is not a plain file"),
        ("pipe.png", "is not a plain file"),
    ] {
        let path = root.join(name).to_str().unwrap().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let (at, places) = (path.clone(), places.clone());
        // Whoever opens a pipe the usual way waits for its other end.
        std::thread::spawn(move || tx.send(figures::read(&at, &places)));
        let got = rx.recv_timeout(std::time::Duration::from_secs(20));
        let no = got.expect("it waits").unwrap_err();
        assert_eq!(no, format!("`{path}` {says}"));
    }
}

#[test]
fn without_a_home_folder_no_picture_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.png"), holds("png")).unwrap();
    let places = Places {
        folder: root.clone(),
        home: None,
        temporary: vec![root.clone()],
    };
    let path = root.join("a.png");
    assert!(figures::read(path.to_str().unwrap(), &places).is_err());
}

#[test]
fn the_places_of_this_process_have_no_link_in_them() {
    let here = Places::here().unwrap();
    for p in here
        .temporary
        .iter()
        .chain([&here.folder])
        .chain(&here.home)
    {
        assert_eq!(&p.canonicalize().unwrap(), p);
    }
    assert!(here.temporary.len() >= 2, "{here:?}");
}
