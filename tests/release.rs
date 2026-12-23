//! Finding a release, getting it and checking it, with a server on this Mac in place of GitHub.

mod budget;
mod github;

use budget::Budget;
use github::{mark, marked, server, sh, sum, zip, zipped};
use millryte::seal;
use millryte::update::fetch::Why;
use millryte::update::release::{accept, zip_name, Files, Not};
use std::path::{Path, PathBuf};

const APP: &str = "test.millryte.release";

fn check(files: &Files, release: Option<&str>) -> Result<String, Not> {
    let into = tempfile::tempdir().unwrap();
    let sealed = |p: &Path| seal::sealed(p, &format!("identifier \"{APP}\"")).ok();
    let (at, app) = accept(files, into.path(), "0.8.0", release, &sealed)?;
    assert!(at.starts_with(into.path()));
    Ok(app.version)
}

#[test]
fn a_file_is_accepted_only_if_everything_about_it_is_right() {
    let _budget = Budget::take(1);
    let dir = |name: &str| {
        let d = tempfile::Builder::new().prefix(name).tempdir().unwrap();
        let at = d.path().to_owned();
        (d, at)
    };
    let (_d, d) = dir("good");
    let good = zipped(&d, "0.9.0", APP);
    assert_eq!(check(&good, None).unwrap(), "0.9.0");
    assert_eq!(check(&good, Some("0.9.0")).unwrap(), "0.9.0");
    assert_eq!(check(&good, Some("0.9.1")), Err(Not::Other("0.9.0".into())));

    // The company's signature is asked for, and this one has none.
    let into = tempfile::tempdir().unwrap();
    let real = |p: &Path| seal::sealed(p, &seal::requirement(APP)).ok();
    let e = accept(&good, into.path(), "0.8.0", None, &real).err();
    assert_eq!(e, Some(Not::Signed));

    for (sum, want) in [
        ("0".repeat(64), Not::Sum),
        ("".into(), Not::Sum),
        ("abc".into(), Not::Sum),
    ] {
        std::fs::write(&good.sum, sum).unwrap();
        assert_eq!(check(&good, None), Err(want));
    }
    std::fs::remove_file(&good.sum).unwrap();
    assert_eq!(check(&good, None), Err(Not::NoSum));

    // Changed after it was signed, with a sum that fits.
    std::fs::write(d.join("Millryte.app/Contents/more"), "x").unwrap();
    assert_eq!(check(&zip(&d, "0.9.0"), None), Err(Not::Signed));

    let (_d, d) = dir("other");
    assert_eq!(
        check(&zipped(&d, "0.9.0", "test.other"), None),
        Err(Not::Signed)
    );
    for v in ["0.8.0", "0.7.9"] {
        let (_d, d) = dir("old");
        assert_eq!(
            check(&zipped(&d, v, APP), None),
            Err(Not::Newer("0.8.0".into()))
        );
    }
    let (_d, d) = dir("beta");
    let beta = Not::Version("0.9.0-beta".into());
    assert_eq!(check(&zipped(&d, "0.9.0-beta", APP), None), Err(beta));

    // No zip at all, and one with only a link to an app.
    let (_d, d) = dir("none");
    let text = Files::of(d.join("a.zip"));
    std::fs::write(&text.zip, "no zip").unwrap();
    sum(&text);
    assert_eq!(check(&text, None), Err(Not::NoMillryte));
    std::os::unix::fs::symlink("/Applications", d.join("Millryte.app")).unwrap();
    sh(
        &d,
        "/usr/bin/zip",
        &["-q", "-y", "link.zip", "Millryte.app"],
    );
    let link = Files::of(d.join("link.zip"));
    sum(&link);
    assert_eq!(check(&link, None), Err(Not::NoMillryte));
}

/// With the mark, macOS would run the app from a temporary path.
#[test]
fn the_mark_of_a_download_is_taken_off_after_the_signature_was_checked() {
    let _budget = Budget::take(1);
    let d = tempfile::tempdir().unwrap();
    let files = zipped(d.path(), "0.9.0", APP);
    mark(&files.zip);
    let into = tempfile::tempdir().unwrap();
    let seen = std::sync::atomic::AtomicUsize::new(0);
    let sealed = |p: &Path| {
        seen.store(marked(p), std::sync::atomic::Ordering::SeqCst);
        seal::sealed(p, &format!("identifier \"{APP}\"")).ok()
    };
    let (app, _) = accept(&files, into.path(), "0.8.0", None, &sealed).unwrap();
    assert!(
        seen.into_inner() > 3,
        "it still had the mark when it was checked"
    );
    assert_eq!(marked(&app), 0);
    // One that is not ours keeps it.
    let into = tempfile::tempdir().unwrap();
    let e = accept(&files, into.path(), "0.8.0", None, &|_| None).err();
    assert_eq!(e, Some(Not::Signed));
    assert!(marked(&into.path().join("Millryte.app")) > 3);
}

/// Through `..`, a whole path, or a link that is in the same file.
#[test]
fn a_file_cannot_write_outside_its_folder() {
    let _budget = Budget::take(1);
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let make = "import sys,zipfile,stat\n\
        z=zipfile.ZipFile(sys.argv[1],'w'); out=sys.argv[2]\n\
        l=zipfile.ZipInfo('Millryte.app/way'); l.create_system=3; l.external_attr=(stat.S_IFLNK|0o777)<<16\n\
        z.writestr({'dots':'../dots','whole':out+'/whole','link':l}[sys.argv[3]], out if sys.argv[3]=='link' else 'x')\n\
        if sys.argv[3]=='link': z.writestr('Millryte.app/way/link','x')\n\
        z.close()\n";
    for how in ["dots", "whole", "link"] {
        let files = Files::of(d.path().join(format!("{how}.zip")));
        let args = [
            "-I",
            "-c",
            make,
            files.zip.to_str().unwrap(),
            out.to_str().unwrap(),
            how,
        ];
        sh(d.path(), "/usr/bin/python3", &args);
        sum(&files);
        let into = d.path().join("into").join(how);
        std::fs::create_dir_all(&into).unwrap();
        assert!(
            accept(&files, &into, "0.8.0", None, &|_| None).is_err(),
            "{how}"
        );
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "{how}");
        assert!(!d.path().join("into/dots").is_file());
    }
}

#[test]
fn the_newest_release_is_found_by_one_request() {
    let _budget = Budget::take(1);
    let s = server();
    let page = |p: &str| format!("{}/o/r/releases{p}", s.at);
    for (to, want) in [
        (page("/tag/v0.9.0"), Some(Some("0.9.0"))),
        (page(""), Some(None)),
        (page("/tag/v0.9.0-beta"), None),
        (page("/tag/v0.9.0/../../x"), None),
        ("https://example.test/o/r/releases/tag/v9.9.9".into(), None),
        (String::new(), None),
    ] {
        s.put("/o/r/releases/latest", 302, &to, b"");
        s.asked.lock().unwrap().clear();
        let got = s.releases(&[]).latest().ok();
        assert_eq!(got, want.map(|v| v.map(str::to_owned)), "{to}");
        assert_eq!(*s.asked.lock().unwrap(), ["/o/r/releases/latest"]);
    }
}

#[test]
fn a_release_is_downloaded_from_the_second_host_and_checked() {
    let _budget = Budget::take(1);
    let (github, assets) = (server(), server());
    let d = tempfile::tempdir().unwrap();
    let made = zipped(d.path(), "0.9.0", APP);
    let name = zip_name("0.9.0");
    for (file, end) in [(&made.zip, ""), (&made.sum, ".sha256")] {
        let from = format!("/o/r/releases/download/v0.9.0/{name}{end}");
        let to = format!("{}/f{end}?key=1", assets.at);
        github.put(&from, 302, &to, b"");
        assets.put(
            &format!("/f{end}?key=1"),
            200,
            "",
            &std::fs::read(file).unwrap(),
        );
    }
    let folder: PathBuf = d.path().join("in");
    std::fs::create_dir(&folder).unwrap();
    let files = github.releases(&[&assets]).get("0.9.0", &folder).unwrap();
    assert_eq!(check(&files, Some("0.9.0")).unwrap(), "0.9.0");
    // Without its sum the large file is not even asked for.
    assets.asked.lock().unwrap().clear();
    assets.put("/f.sha256?key=1", 404, "", b"");
    let e = github.releases(&[&assets]).get("0.9.0", &folder).err();
    assert_eq!(e, Some(Why::Status(404)));
    assert_eq!(assets.asked.lock().unwrap().len(), 1);
}
