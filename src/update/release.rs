//! Finds the newest release, gets it, and checks it. **Nothing from outside is run or offered before `accept` has passed it.**

use super::fetch::{Fetch, Why};
use super::helper::newer;
use super::store;
use super::swap::{App, Sealed};
use crate::spawn::{self, Exit};
use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A release is about 60 MB.
const MOST: u64 = 500 << 20;
const LONG: Duration = Duration::from_secs(30 * 60);

/// Where the releases are.
pub struct Releases {
    pub fetch: Fetch,
    /// The page of the repository, at one of the hosts of `fetch`.
    pub page: String,
}

impl Releases {
    /// The only two hosts that Millryte ever asks. The second one is where GitHub keeps the files.
    pub fn real() -> Releases {
        Releases {
            fetch: Fetch {
                origins: vec![
                    "https://github.com".into(),
                    "https://release-assets.githubusercontent.com".into(),
                ],
                agent: "Millryte".into(),
            },
            page: "https://github.com/devergehq/millryte".into(),
        }
    }

    /// A test copy can name a server on this Mac that plays GitHub.
    #[cfg(debug_assertions)]
    pub fn for_a_test(bundle: &Path) -> Option<Releases> {
        let at = std::fs::read_to_string(bundle.join("Contents/Resources/test-github")).ok()?;
        let at = at.trim();
        Some(Releases {
            page: format!("{at}/o/r"),
            fetch: Fetch {
                origins: vec![at.into()],
                agent: "Millryte".into(),
            },
        })
    }

    /// The version of the newest release, or `None` if there is none. One request, of which only the redirect is read.
    pub fn latest(&self) -> Result<Option<String>, Why> {
        let page = format!("{}/releases", self.page);
        let to = self.fetch.redirect(&format!("{page}/latest"))?;
        let to = to.unwrap_or_default();
        if to == page {
            return Ok(None);
        }
        let version = to.strip_prefix(&format!("{page}/tag/v"));
        match version.filter(|v| is_version(v)) {
            Some(v) => Ok(Some(v.into())),
            None => Err(Why::Other("GitHub names no version".into())),
        }
    }

    /// Puts both files of a release into `folder`, which only this program writes to. The small one comes first: without it the
    /// large one is of no use.
    pub fn get(&self, version: &str, folder: &Path) -> Result<Files, Why> {
        let name = zip_name(version);
        let at = format!("{}/releases/download/v{version}/{name}", self.page);
        let files = Files::of(folder.join(&name));
        self.fetch.get(
            &format!("{at}.sha256"),
            &files.sum,
            4096,
            Duration::from_secs(60),
        )?;
        self.fetch.get(&at, &files.zip, MOST, LONG)?;
        Ok(files)
    }
}

/// `scripts/pack-release.sh` asks the app for it, so there is no second place that knows the name.
pub fn zip_name(version: &str) -> String {
    format!("Millryte-v{version}-macos.zip")
}

/// Three numbers and nothing else, so that it can be part of an address, a file name and a text.
pub fn is_version(v: &str) -> bool {
    let number = |n: &str| {
        let digits = n.bytes().all(|b| b.is_ascii_digit());
        digits && (1..=6).contains(&n.len()) && (n == "0" || !n.starts_with('0'))
    };
    v.split('.').count() == 3 && v.split('.').all(number)
}

pub struct Files {
    pub zip: PathBuf,
    pub sum: PathBuf,
}

impl Files {
    /// The sum is in a file beside it, with `.sha256` after the whole name.
    pub fn of(zip: PathBuf) -> Files {
        let mut sum = zip.clone().into_os_string();
        sum.push(".sha256");
        let sum = sum.into();
        Files { zip, sum }
    }
}

/// Why a file is not accepted. The texts are what the user has agreed to: "This file was not accepted: ...".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Not {
    NoSum,
    Sum,
    NoMillryte,
    Signed,
    /// Not newer than this one, which the user has.
    Newer(String),
    /// Its version is not three numbers.
    Version(String),
    /// Another version than its release says. Only a download can be that, and it is only for the log.
    Other(String),
    Read(String),
    /// There is no room to unpack it.
    NoRoom(String),
}

impl std::fmt::Display for Not {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Not::NoSum => f.write_str("there is no .sha256 file beside it"),
            Not::Sum => f.write_str("its sum is wrong"),
            Not::NoMillryte => f.write_str("there is no Millryte in it"),
            Not::Signed => f.write_str("it is not signed by Deverge"),
            Not::Newer(than) => write!(f, "it is not newer than {than}, which you have"),
            Not::Version(v) => write!(f, "its version, {v}, is not made of three plain numbers"),
            Not::Other(v) => write!(f, "it is version {v}, and not the one of its release"),
            Not::Read(e) | Not::NoRoom(e) => write!(f, "it could not be read: {e}"),
        }
    }
}

/// Unpacks the file into `into`, a new and empty folder, and checks it. Gives the app, which has not been run. After an error
/// the folder can hold anything, and must go.
pub fn accept(
    files: &Files,
    into: &Path,
    now: &str,
    release: Option<&str>,
    sealed: Sealed,
) -> Result<(PathBuf, App), Not> {
    let read = |e: std::io::Error| Not::Read(e.to_string());
    let said = match std::fs::read(&files.sum) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Not::NoSum),
        Err(e) => return Err(read(e)),
    };
    let said = String::from_utf8_lossy(&said).to_lowercase();
    // As `shasum` writes it: the sum, and then the name.
    let want = said.split_whitespace().next().unwrap_or_default();
    if want.len() != 64 || sha256(&files.zip).map_err(read)? != want {
        return Err(Not::Sum);
    }
    let text = |p: &Path| {
        let text = p.to_str().map(str::to_owned);
        text.ok_or_else(|| Not::Read("a path that is not UTF-8".into()))
    };
    let size = std::fs::metadata(&files.zip).map_err(read)?.len();
    // Unpacked, it is two to three times as large.
    store::room(into, size * 4).map_err(|e| Not::NoRoom(e.to_string()))?;
    // Unlike `ditto`, `tar` is documented to write nothing outside the folder, neither through `..` nor through a link.
    let (zip, to) = (text(&files.zip)?, text(into)?);
    let args = ["-x", "-f", &zip, "-C", &to];
    let done = spawn::run(
        Path::new("/usr/bin/tar"),
        &args,
        Duration::from_secs(300),
        || {},
    );
    if !matches!(done, Some((Exit::Code(0), _))) {
        return Err(Not::NoMillryte);
    }
    let app = into.join("Millryte.app");
    // Not a link to one.
    if !std::fs::symlink_metadata(&app).is_ok_and(|m| m.is_dir()) {
        return Err(Not::NoMillryte);
    }
    if sealed(&app).is_none() {
        return Err(Not::Signed);
    }
    let new = App::at(&app).map_err(read)?;
    if !is_version(&new.version) {
        return Err(Not::Version(new.version));
    }
    if release.is_some_and(|r| r != new.version) {
        return Err(Not::Other(new.version));
    }
    if !newer(&new.version, now) {
        return Err(Not::Newer(now.into()));
    }
    // A file from a browser has the mark of a download, and `tar` gives it to all that it unpacks. macOS would run the app from
    // a temporary path. Not before the signature was checked.
    crate::place::take_off(&app);
    Ok((app, new))
}

extern "C" {
    fn CC_SHA256_Init(c: *mut c_void) -> i32;
    fn CC_SHA256_Update(c: *mut c_void, data: *const c_void, len: u32) -> i32;
    fn CC_SHA256_Final(md: *mut u8, c: *mut c_void) -> i32;
}

/// By macOS's own library.
pub fn sha256(file: &Path) -> std::io::Result<String> {
    sha256_of(std::fs::File::open(file)?)
}

pub fn sha256_of(mut f: impl Read) -> std::io::Result<String> {
    // CC_SHA256_CTX is 26 numbers of 32 bits. A little more does no harm.
    let mut state = [0u64; 16];
    let state = state.as_mut_ptr().cast::<c_void>();
    let (mut part, mut sum) = (vec![0u8; 1 << 16], [0u8; 32]);
    unsafe { CC_SHA256_Init(state) };
    loop {
        match f.read(&mut part) {
            Ok(0) => break,
            Ok(n) => {
                unsafe { CC_SHA256_Update(state, part.as_ptr().cast(), n as u32) };
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    unsafe { CC_SHA256_Final(sum.as_mut_ptr(), state) };
    Ok(sum.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_three_numbers_are_a_version() {
        assert!(is_version("0.9.0") && is_version("1.10.23"));
        for v in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.3-beta",
            "v1.2.3",
            "01.2.3",
            "1..3",
            "1.2.3/..",
            "1.2.+3",
            "1.2.1234567",
        ] {
            assert!(!is_version(v), "{v}");
        }
    }

    #[test]
    fn the_sum_is_the_one_that_everybody_gets() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("f");
        std::fs::write(&f, "abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(&f).unwrap(), abc);
        // Longer than one part.
        std::fs::write(&f, vec![b'x'; 200_001]).unwrap();
        let args = ["-a", "256", f.to_str().unwrap()];
        let said = spawn::output(Path::new("/usr/bin/shasum"), &args, Duration::from_secs(20));
        assert!(said.unwrap().starts_with(&sha256(&f).unwrap()));
    }
}
