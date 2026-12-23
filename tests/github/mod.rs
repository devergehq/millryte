//! A server on this Mac in place of GitHub, and zipped apps in place of releases.
#![allow(dead_code)]

use millryte::update::fetch::Fetch;
use millryte::update::release::{sha256, zip_name, Files, Releases};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

pub fn sh(dir: &Path, program: &str, args: &[&str]) {
    let done = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(done.status.success(), "{program} {args:?}: {done:?}");
}

/// As a browser marks what it has downloaded.
pub fn mark(file: &Path) {
    let value = "0083;694a0000;Safari;0F0E0D0C-0000-0000-0000-000000000000";
    let args = ["-w", MARK, value, file.to_str().unwrap()];
    sh(Path::new("/"), "/usr/bin/xattr", &args);
}

const MARK: &str = "com.apple.quarantine";

/// How many files and folders in there have the mark.
pub fn marked(at: &Path) -> usize {
    let args = ["-r", "-l", at.to_str().unwrap()];
    let out = Command::new("/usr/bin/xattr").args(args).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).matches(MARK).count()
}

/// An app that is signed without a certificate, zipped as a release is, with its sum beside it.
pub fn zipped(dir: &Path, version: &str, identifier: &str) -> Files {
    let c = dir.join("Millryte.app/Contents");
    std::fs::create_dir_all(c.join("MacOS")).unwrap();
    std::fs::copy("/usr/bin/true", c.join("MacOS/Millryte")).unwrap();
    let list = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Millryte</string>\
         <key>CFBundleIdentifier</key><string>{identifier}</string>\
         <key>CFBundlePackageType</key><string>APPL</string>\
         <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
    );
    std::fs::write(c.join("Info.plist"), list).unwrap();
    let sign = [
        "--force",
        "--timestamp=none",
        "--sign",
        "-",
        "--identifier",
        identifier,
        "Millryte.app",
    ];
    sh(dir, "/usr/bin/codesign", &sign);
    zip(dir, version)
}

pub fn zip(dir: &Path, version: &str) -> Files {
    let name = zip_name(version);
    let args = [
        "-c",
        "-k",
        "--sequesterRsrc",
        "--keepParent",
        "Millryte.app",
        &name,
    ];
    sh(dir, "/usr/bin/ditto", &args);
    let files = Files::of(dir.join(&name));
    sum(&files);
    files
}

pub fn sum(files: &Files) {
    let line = format!("{}  a name\n", sha256(&files.zip).unwrap());
    std::fs::write(&files.sum, line).unwrap();
}

type Pages = Arc<Mutex<HashMap<String, (u16, String, Vec<u8>)>>>;

/// Plays GitHub: each path has its status, a redirect and a body.
pub struct Server {
    pub at: String,
    pages: Pages,
    pub asked: Arc<Mutex<Vec<String>>>,
}

pub fn server() -> Server {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let pages: Pages = Arc::default();
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let (p, a) = (pages.clone(), asked.clone());
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = c.unwrap();
            let lines = BufReader::new(&c).lines().map_while(Result::ok);
            let head: Vec<String> = lines.take_while(|l| !l.is_empty()).collect();
            let Some(path) = head.first().and_then(|l| l.split(' ').nth(1)) else {
                continue;
            };
            a.lock().unwrap().push(path.to_owned());
            let page = p.lock().unwrap().get(path).cloned();
            let (status, to, body) = page.unwrap_or((404, String::new(), vec![]));
            let to = if to.is_empty() {
                to
            } else {
                format!("Location: {to}\r\n")
            };
            let head = format!(
                "HTTP/1.1 {status} x\r\n{to}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = c
                .write_all(head.as_bytes())
                .and_then(|()| c.write_all(&body));
        }
    });
    Server { at, pages, asked }
}

impl Server {
    pub fn put(&self, path: &str, status: u16, to: &str, body: &[u8]) {
        let page = (status, to.to_owned(), body.to_owned());
        self.pages.lock().unwrap().insert(path.into(), page);
    }

    pub fn releases(&self, others: &[&Server]) -> Releases {
        let origins = [self].iter().chain(others).map(|s| s.at.clone()).collect();
        Releases {
            fetch: Fetch {
                origins,
                agent: "Millryte".into(),
            },
            page: format!("{}/o/r", self.at),
        }
    }

    /// Make it the newest one, with these files at the server itself.
    pub fn release(&self, version: &str, files: &Files) {
        let page = format!("{}/o/r/releases/tag/v{version}", self.at);
        self.put("/o/r/releases/latest", 302, &page, b"");
        let at = format!("/o/r/releases/download/v{version}/{}", zip_name(version));
        self.put(&at, 200, "", &std::fs::read(&files.zip).unwrap());
        let sum = std::fs::read(&files.sum).unwrap();
        self.put(&format!("{at}.sha256"), 200, "", &sum);
    }

    pub fn times(&self, end: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|p| p.ends_with(end)).count()
    }
}
