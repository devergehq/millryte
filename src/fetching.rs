//! The files of a copy of the records on their way to another Mac: part 11 of docs/mac-agreement.md (DEV-2006). "Old" gives them, "New"
//! fetches them.
//!
//! **Nothing here says that a copy is whole.** Only `moving::check_arrived` does, which hashes everything again and forces it to the disk.
//! So nothing is forced to the disk here, and before the first byte is written, the word of an earlier check is taken back.
//!
//! Nothing here knows who may fetch, or when. Whoever reads the first line of a stream looks at that, and hands the rest to `take_offer` or
//! `give`. Nobody does yet.

use crate::across::asks::{can_be_a_name, shown, LINE};
use crate::across::check::{Code, Refused};
use crate::across::folder::is_name;
use crate::across::link::Stream;
use crate::link::wire::unhex;
use crate::moving::{self, Seen, Sent, CALLS};
use crate::old_records::{clone, remove, there};
use crate::update::release::{sha256, sha256_of};
use crate::update::store;
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The most that one exchange brings, of a file or of the list. Part 1 has the same limit.
const PIECE: u64 = 64 << 20;
/// More than any disk has. Below it, no sum of sizes runs over.
const MOST: u64 = 1 << 60;
/// Files and folders of one copy, together. **Chosen, not measured.** Old looks at it, too, before it offers a copy.
const MANY: usize = 100_000;
/// If nothing arrives for so long, New asks again.
const STILL: Duration = Duration::from_secs(30);
/// The folder in a copy for files that are not whole yet, each named by its SHA-256. No tool has this name, so whoever looks at the records
/// in the copy never sees one.
const PARTS: &str = ".parts";

/// Why it did not go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The link broke, or nothing came for too long. What has arrived stays, and the next `run` goes on there.
    Cut(String),
    /// This Mac could not write or read, as with a full disk. What was written stays, and the next `run` goes on there.
    Disk(String),
    /// The other Mac said no, or said something that was not agreed.
    Refused { code: String, text: String },
    /// This file is not the one in the list, also after it was fetched a second time, from its first byte on. It is deleted.
    Wrong(String),
}

type Result<T> = std::result::Result<T, Stop>;

fn cut(e: impl Display) -> Stop {
    Stop::Cut(e.to_string())
}

fn disk(e: impl Display) -> Stop {
    Stop::Disk(e.to_string())
}

fn not_agreed() -> Stop {
    Stop::Refused {
        code: "malformed".into(),
        text: "The other Mac said something that was not agreed".into(),
    }
}

/// What stands under `offer`. The list follows the line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub copy: String,
    pub trial: bool,
    /// Of the list.
    pub bytes: u64,
    pub sha256: String,
}

/// What stands under `fetch`: a file by its number in the list, from this byte on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fetch {
    pub copy: String,
    pub file: usize,
    pub from: u64,
}

// ---------------------------------------------------------------- the list

/// What is in a copy. **There is none that was not checked**, on either Mac, so its names can only lead into the folder of the copy.
#[derive(Debug, Clone, PartialEq)]
pub struct List {
    sent: Sent,
    /// As it goes over the link. `ready.json` names the SHA-256 of the same bytes.
    text: Vec<u8>,
    /// By number, with the path from the folder of the copy.
    files: Vec<(String, Seen)>,
}

impl List {
    /// `tools` are those of this Mac. Both Macs have the same, so each has to be in the list, once. **One bad name, and there is no list.**
    pub fn new(sent: Sent, tools: &[&str]) -> std::result::Result<List, String> {
        if !is_name(&sent.id) || !is_name(&sent.copy) {
            return Err("The move or its copy has no proper number".into());
        }
        let mut has: Vec<_> = sent.records.iter().map(|r| r.tool.as_str()).collect();
        let mut tools = tools.to_vec();
        has.sort_unstable();
        tools.sort_unstable();
        if has != tools || sent.calls.tool != CALLS {
            return Err("The list does not have each tool once".into());
        }
        let (mut files, mut bytes, mut many) = (vec![], 0u64, 0);
        for r in sent.records.iter().chain([&sent.calls]) {
            let bad = |name: &str, why| format!("{}: the file {name:?} {why}", r.tool);
            // By the name that macOS compares: each folder as it is spelled, and `None` for a file.
            let mut all: BTreeMap<String, Option<&str>> = BTreeMap::new();
            for (name, seen) in &r.files {
                if !can_be_a_name(name) {
                    return Err(bad(name, "has a name that cannot be used"));
                }
                let twice = || bad(name, "has the name of another one for macOS");
                for (end, _) in name.match_indices('/') {
                    let folder = Some(&name[..end]);
                    if *all.entry(for_macos(&name[..end])).or_insert(folder) != folder {
                        return Err(twice());
                    }
                }
                if all.insert(for_macos(name), None).is_some() {
                    return Err(twice());
                }
                // It becomes the name of a file, too.
                if unhex(&seen.sha256).is_none() {
                    return Err(bad(name, "has no proper SHA-256"));
                }
                let sum = bytes.checked_add(seen.bytes).filter(|s| *s <= MOST);
                bytes = sum.ok_or_else(|| bad(name, "is too large"))?;
                files.push((format!("{}/{name}", r.tool), seen.clone()));
                if many + all.len() > MANY {
                    let why = "The records have more files and folders than can be moved";
                    return Err(format!("{why}. The most is {MANY}"));
                }
            }
            many += all.len();
        }
        let text = serde_json::to_vec(&sent).map_err(|e| e.to_string())?;
        Ok(List { sent, text, files })
    }

    pub fn sent(&self) -> &Sent {
        &self.sent
    }

    /// Where New puts this copy.
    pub fn folder(&self, home: &Path) -> PathBuf {
        home.join("incoming").join(&self.sent.copy)
    }
}

/// Two names that are one for macOS's disks are the same here: those that differ only in capitals, or in how an accent is written.
fn for_macos(name: &str) -> String {
    let low = name.to_lowercase();
    if low.is_ascii() {
        return low;
    }
    let one_way = NSString::from_str(&low).decomposedStringWithCanonicalMapping();
    one_way.to_string()
}

// ---------------------------------------------------------------- what is said

fn say(to: &mut dyn Stream, line: &Value) -> std::io::Result<()> {
    to.write_all(format!("{line}\n").as_bytes())
}

/// What the other Mac answers under `kind`.
fn heard(from: &mut impl BufRead, kind: &str) -> Result<Value> {
    let mut line = vec![];
    let most = LINE as u64 + 1;
    Read::take(&mut *from, most)
        .read_until(b'\n', &mut line)
        .map_err(cut)?;
    if line.last() != Some(&b'\n') {
        return Err(match line.len() > LINE {
            true => not_agreed(),
            false => cut("The other Mac ended before it had answered"),
        });
    }
    let mut said: Value = serde_json::from_slice(&line).map_err(|_| not_agreed())?;
    if let Some(no) = said.get("refused") {
        let word = |w: &str| shown(no[w].as_str().unwrap_or_default());
        return Err(Stop::Refused {
            code: word("code"),
            text: word("text"),
        });
    }
    said.get_mut(kind).map(Value::take).ok_or_else(not_agreed)
}

/// Old says that there is a copy, and sends its list. `stream` is a new one.
pub fn offer(list: &List, trial: bool, stream: &mut dyn Stream) -> Result<()> {
    let offer = Offer {
        copy: list.sent.copy.clone(),
        trial,
        bytes: list.text.len() as u64,
        sha256: sha256_of(&*list.text).map_err(disk)?,
    };
    if offer.bytes > PIECE {
        return Err(disk("The list of the files is too large to send"));
    }
    stream.limit(Some(STILL)).map_err(cut)?;
    // New may say no before it has read all of it, and then this fails. What it said counts.
    let line = json!({ "move": { "id": list.sent.id, "offer": offer } });
    let _ = say(stream, &line)
        .and_then(|()| stream.write_all(&list.text))
        .and_then(|()| stream.finish());
    match heard(&mut BufReader::new(stream), "offer")? {
        Value::Bool(true) => Ok(()),
        _ => Err(not_agreed()),
    }
}

/// New reads the list behind the line of an `offer`, and answers. **Nothing is written to the disk.** `id` is what the line says.
pub fn take_offer(
    id: &str,
    offer: &Offer,
    tools: &[&str],
    stream: &mut BufReader<Box<dyn Stream>>,
) -> std::result::Result<List, Refused> {
    let taken = read_list(id, offer, tools, stream);
    let to = stream.get_mut();
    // If this does not arrive, Old offers it again.
    let _ = match &taken {
        Ok(_) => say(&mut **to, &json!({ "offer": true })),
        Err(no) => to.write_all(format!("{}\n", no.line()).as_bytes()),
    }
    .and_then(|()| to.finish());
    taken
}

fn read_list(
    id: &str,
    offer: &Offer,
    tools: &[&str],
    from: &mut impl Read,
) -> std::result::Result<List, Refused> {
    let bad = |why: &str| Refused::new(Code::Malformed, why);
    if offer.bytes > PIECE {
        let why = "The list of the files is too large";
        return Err(Refused::new(Code::TooLarge, why));
    }
    let mut text = vec![];
    let read = from.take(offer.bytes).read_to_end(&mut text);
    if read.is_err() || text.len() as u64 != offer.bytes {
        let why = "The list of the files did not arrive";
        return Err(Refused::new(Code::Unavailable, why));
    }
    if sha256_of(&*text).ok().as_ref() != Some(&offer.sha256) {
        return Err(bad("The list of the files is not the one that was offered"));
    }
    let not_a_list = |_| bad("The list of the files cannot be read");
    let sent: Sent = serde_json::from_slice(&text).map_err(not_a_list)?;
    if sent.id != id || sent.copy != offer.copy {
        return Err(bad("The list of the files is that of another copy"));
    }
    let list = List::new(sent, tools).map_err(|why| bad(&why))?;
    // Otherwise `ready.json` would name another SHA-256 than Old does, and something in the list would have been left out here.
    if list.text != text {
        return Err(bad("The list of the files is not written as agreed"));
    }
    Ok(list)
}

// ---------------------------------------------------------------- Old gives a file

/// Old answers a `fetch` from the copy in `at`. **New names a number and never a path.** An error means that New did not get all of it, and
/// it will ask again.
pub fn give(list: &List, at: &Path, ask: &Fetch, stream: &mut dyn Stream) -> std::io::Result<()> {
    give_piece(list, at, ask, stream, PIECE)
}

fn give_piece(
    list: &List,
    at: &Path,
    ask: &Fetch,
    to: &mut dyn Stream,
    piece: u64,
) -> std::io::Result<()> {
    let open = || {
        let asked = list.files.get(ask.file);
        let asked = asked.filter(|(_, f)| ask.copy == list.sent.copy && ask.from < f.bytes);
        let why = "There is nothing like that in this copy";
        let (name, seen) = asked.ok_or_else(|| Refused::new(Code::Malformed, why))?;
        let gone = |why| Refused::new(Code::Unavailable, format!("The copy of {name} {why}"));
        let mut file = open_plain(OpenOptions::new().read(true), &at.join(name))
            .map_err(|e| gone(format!("cannot be read there: {e}")))?;
        if file.metadata().ok().map(|m| m.len()) != Some(seen.bytes) {
            return Err(gone("has changed there".into()));
        }
        file.seek(SeekFrom::Start(ask.from))
            .map_err(|e| gone(format!("cannot be read there: {e}")))?;
        Ok((file, piece.min(seen.bytes - ask.from)))
    };
    match open() {
        Err(no) => to.write_all(format!("{}\n", no.line()).as_bytes())?,
        Ok((file, bytes)) => {
            say(to, &json!({ "fetch": { "bytes": bytes } }))?;
            if std::io::copy(&mut file.take(bytes), to)? != bytes {
                return Err(ErrorKind::UnexpectedEof.into());
            }
        }
    }
    to.finish()
}

/// Never through a link.
fn open_plain(how: &mut OpenOptions, at: &Path) -> std::io::Result<File> {
    how.mode(0o600).custom_flags(libc::O_NOFOLLOW).open(at)
}

// ---------------------------------------------------------------- New fetches them

/// Hears of each step once it is done. For the tests, in which one can also fail.
type Step<'a> = &'a dyn Fn(&str) -> std::io::Result<()>;

/// Gives a new stream to Old, or says why there is none now.
type Open<'a> = &'a mut dyn FnMut() -> std::result::Result<Box<dyn Stream>, Refused>;

/// New's side of one copy, while it arrives. **Only one at a time for each copy**: after a break, the one before could still be writing.
pub struct Fetching<'a> {
    list: &'a List,
    at: PathBuf,
    earlier: &'a [PathBuf],
    /// The files before this one are in their places.
    next: usize,
    piece: u64,
    step: Step<'a>,
    /// Locked. The lock ends with this, or with the app.
    alone: File,
}

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        // Closing it is not enough: a program that another thread starts just now has it open, too, for a moment.
        let _ = self.alone.unlock();
    }
}

/// Whether this is a plain file with this content.
fn is(at: &Path, seen: &Seen) -> std::io::Result<bool> {
    Ok(length(at)? == Some(seen.bytes) && sha256(at)? == seen.sha256)
}

/// Of a plain file.
fn length(at: &Path) -> std::io::Result<Option<u64>> {
    Ok(there(at)?.filter(|m| m.is_file()).map(|m| m.len()))
}

/// How many bytes of a file still need room. By the lengths alone, so it is a guess: **whether a file counts, its SHA-256 says.**
fn to_come(at: &Path, earlier: &[PathBuf], name: &str, seen: &Seen) -> std::io::Result<u64> {
    for folder in earlier.iter().map(PathBuf::as_path).chain([at]) {
        if length(&folder.join(name))? == Some(seen.bytes) {
            return Ok(0);
        }
    }
    let has = length(&at.join(PARTS).join(&seen.sha256))?.unwrap_or(0);
    Ok(seen.bytes.saturating_sub(has))
}

impl<'a> Fetching<'a> {
    /// `home` is Millryte's folder. `earlier` are the folders of earlier copies of the same move: a file that one of them has in the same
    /// place with the same SHA-256 is not fetched again.
    ///
    /// From here on the copy does not count as checked.
    pub fn begin(home: &Path, list: &'a List, earlier: &'a [PathBuf]) -> Result<Fetching<'a>> {
        Fetching::with(home, list, earlier, PIECE, &|_| Ok(()))
    }

    fn with(
        home: &Path,
        list: &'a List,
        earlier: &'a [PathBuf],
        piece: u64,
        step: Step<'a>,
    ) -> Result<Fetching<'a>> {
        let at = list.folder(home);
        let names = list.files.iter().map(|(name, _)| name.as_str());
        for name in names.chain([PARTS]) {
            let mut on_the_way = home.to_path_buf();
            for part in ["incoming", &list.sent.copy]
                .into_iter()
                .chain(name.split('/'))
            {
                on_the_way.push(part);
                match there(&on_the_way).map_err(disk)? {
                    None => break,
                    Some(m) if m.is_symlink() => {
                        return Err(disk(format!("{} is a link", on_the_way.display())))
                    }
                    _ => {}
                }
            }
        }
        let mut missing = 0;
        for (name, seen) in &list.files {
            missing += to_come(&at, earlier, name, seen).map_err(disk)?;
        }
        if missing > 0 {
            store::room(home, missing).map_err(disk)?;
        }
        moving::not_ready(&at).map_err(disk)?;
        step("not ready").map_err(disk)?;
        let parts = at.join(PARTS);
        for folder in [&at, &parts] {
            store::folder(folder).map_err(disk)?;
        }
        step("folder").map_err(disk)?;
        let alone = File::open(&parts).map_err(disk)?;
        alone
            .try_lock()
            .map_err(|e| disk(format!("This copy is being fetched already: {e}")))?;
        // Also for a tool without records: whoever looks at the copy opens the folder of each.
        for r in list.sent.records.iter().chain([&list.sent.calls]) {
            store::folder(&at.join(&r.tool)).map_err(disk)?;
        }
        Ok(Fetching {
            list,
            at,
            earlier,
            next: 0,
            piece,
            step,
            alone,
        })
    }

    /// Fetches what is missing. **After an error it can be called again and goes on**, at the byte that it has: with this, or with a new one
    /// after a restart. If it ends well, each file is there with its SHA-256.
    pub fn run(&mut self, open: Open) -> Result<()> {
        while let Some((name, seen)) = self.list.files.get(self.next) {
            self.one(name, seen, open)?;
            self.next += 1;
        }
        remove(&self.at.join(PARTS)).map_err(disk)?;
        self.did("all there")
    }

    fn did(&self, step: &str) -> Result<()> {
        (self.step)(step).map_err(disk)
    }

    fn one(&self, name: &str, seen: &Seen, open: Open) -> Result<()> {
        let to = self.at.join(name);
        let part = self.at.join(PARTS).join(&seen.sha256);
        if is(&to, seen).map_err(disk)? {
            return Ok(());
        }
        if there(&part).map_err(disk)?.is_none() {
            for from in self.earlier.iter().map(|e| e.join(name)) {
                // If it cannot be read or cloned, it is fetched.
                if is(&from, seen).unwrap_or(false) && clone(&from, &part).is_ok() {
                    break;
                }
            }
            self.did("looked at earlier copies")?;
        }
        // After a power cut, a part can have its length and not its content. So a wrong one gets a second try, from the first byte on.
        if !self.whole(&part, seen, open)? && !self.whole(&part, seen, open)? {
            return Err(Stop::Wrong(name.into()));
        }
        self.did("compared")?;
        store::folder(to.parent().unwrap_or(&self.at)).map_err(disk)?;
        std::fs::rename(&part, &to).map_err(disk)?;
        self.did("in its place")
    }

    /// Fetches what is missing in `part`. If it is not the right file then, it is deleted.
    fn whole(&self, part: &Path, seen: &Seen, open: Open) -> Result<bool> {
        let mut file =
            open_plain(OpenOptions::new().append(true).create(true), part).map_err(disk)?;
        self.did("part open")?;
        let mut has = file.metadata().map_err(disk)?.len();
        while has < seen.bytes {
            let most = self.piece.min(seen.bytes - has);
            // Other programs fill the disk, too.
            store::room(&self.at, most).map_err(disk)?;
            has += self.piece_of((has, most), &mut file, open)?;
            self.did("piece")?;
        }
        let right = is(part, seen).map_err(disk)?;
        if !right {
            std::fs::remove_file(part).map_err(disk)?;
        }
        Ok(right)
    }

    /// One exchange: at most `most` bytes from the byte `from` on, to the end of `file`. Gives how many came.
    fn piece_of(&self, (from, most): (u64, u64), file: &mut File, open: Open) -> Result<u64> {
        let mut stream = open().map_err(|no| cut(no.text))?;
        stream.limit(Some(STILL)).map_err(cut)?;
        let ask = Fetch {
            copy: self.list.sent.copy.clone(),
            file: self.next,
            from,
        };
        // If this fails, Old can have said why.
        let line = json!({ "move": { "id": self.list.sent.id, "fetch": ask } });
        let _ = say(&mut *stream, &line).and_then(|()| stream.finish());
        let mut stream = BufReader::new(stream);
        let bytes = heard(&mut stream, "fetch")?["bytes"].as_u64();
        let bytes = bytes
            .filter(|b| (1..=most).contains(b))
            .ok_or_else(not_agreed)?;
        let (mut left, mut some) = (bytes, vec![0; 1 << 16]);
        while left > 0 {
            let most = some.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            match stream.read(&mut some[..most]) {
                Ok(0) => return Err(cut("The other Mac ended in the middle of a file")),
                Ok(n) => {
                    file.write_all(&some[..n]).map_err(disk)?;
                    self.did("some written")?;
                    left -= n as u64;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(cut(e)),
            }
        }
        Ok(bytes)
    }
}

/// A link that breaks after any byte, in place of the one between two Macs. For every exchange in which one side says something and the
/// other one answers.
#[cfg(test)]
pub(crate) mod stand_in {
    use crate::across::link::Stream;
    use std::io::{Cursor, ErrorKind, Read, Result, Write};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// What one read brings at most.
    const READ: usize = 37;

    /// One end of a stream without another one: what can be read from it, and what was written.
    pub struct End(pub Cursor<Vec<u8>>, pub Arc<Mutex<Vec<u8>>>);

    impl Read for End {
        fn read(&mut self, to: &mut [u8]) -> Result<usize> {
            self.0.read(to)
        }
    }
    impl Write for End {
        fn write(&mut self, some: &[u8]) -> Result<usize> {
            self.1.lock().unwrap().write(some)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    impl Stream for End {
        fn finish(&mut self) -> Result<()> {
            Ok(())
        }
        fn limit(&mut self, _: Option<Duration>) -> Result<()> {
            Ok(())
        }
        fn gone(&mut self) -> bool {
            false
        }
    }

    /// What has passed. Shared by all streams of one link.
    #[derive(Debug, Default)]
    pub struct Passed {
        /// Bytes until it breaks, in both directions together. `None`: never.
        pub left: Option<usize>,
        /// Where a message began or ended, in bytes from the start.
        pub edges: Vec<usize>,
        pub all: usize,
        /// Bytes behind the first line of an answer.
        pub behind: usize,
    }

    #[derive(Debug, Default)]
    pub struct Link(pub Mutex<Passed>);

    impl Link {
        /// From now on, it breaks after so many bytes, and counts anew.
        pub fn breaks_after(&self, left: Option<usize>) {
            *self.0.lock().unwrap() = Passed {
                left,
                ..Passed::default()
            };
        }
        /// How many of so many bytes still pass.
        fn pass(&self, n: usize) -> Result<usize> {
            let mut link = self.0.lock().unwrap();
            let n = link.left.map_or(n, |left| left.min(n));
            if n == 0 {
                return Err(ErrorKind::ConnectionReset.into());
            }
            link.left = link.left.map(|left| left - n);
            link.all += n;
            Ok(n)
        }
        fn edge(&self) {
            let mut link = self.0.lock().unwrap();
            let at = link.all;
            link.edges.push(at);
        }
    }

    /// What the other side says to all that was said to it. `None`: that was not whole yet.
    pub type Answers = Arc<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

    /// This side's end of a stream. The other side answers as soon as this one reads.
    pub struct Wire {
        link: Arc<Link>,
        answers: Answers,
        said: Vec<u8>,
        /// The answer, and how long its first line is.
        hears: Option<(Cursor<Vec<u8>>, usize)>,
    }

    impl Wire {
        pub fn new(link: Arc<Link>, answers: Answers) -> Wire {
            Wire {
                link,
                answers,
                said: vec![],
                hears: None,
            }
        }
    }

    impl Write for Wire {
        fn write(&mut self, some: &[u8]) -> Result<usize> {
            let n = self.link.pass(some.len())?;
            self.said.extend(&some[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    impl Read for Wire {
        fn read(&mut self, to: &mut [u8]) -> Result<usize> {
            if self.hears.is_none() {
                let hears = (self.answers)(&self.said).ok_or(ErrorKind::ConnectionReset)?;
                let line = hears.iter().position(|b| *b == b'\n');
                self.link.edge();
                self.hears = Some((Cursor::new(hears), line.map_or(0, |n| n + 1)));
            }
            let (hears, line) = self.hears.as_mut().unwrap();
            let (at, line) = (hears.position() as usize, *line);
            let left = hears.get_ref().len() - at;
            if left == 0 {
                self.link.edge();
                return Ok(0);
            }
            // The line comes by itself.
            let here = if at < line { line - at } else { left };
            let n = self.link.pass(here.min(READ).min(to.len()))?;
            if at < line && at + n == line {
                self.link.edge();
            }
            if at >= line {
                self.link.0.lock().unwrap().behind += n;
            }
            hears.read(&mut to[..n])
        }
    }
    impl Stream for Wire {
        fn finish(&mut self) -> Result<()> {
            Ok(())
        }
        fn limit(&mut self, limit: Option<Duration>) -> Result<()> {
            assert!(limit.is_some(), "it could wait for good");
            Ok(())
        }
        fn gone(&mut self) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::stand_in::*;
    use super::*;
    use crate::across::link::Socket;
    use crate::moving::Records;
    use std::cell::{Cell, RefCell};
    use std::io::Cursor;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};

    const TOOLS: [&str; 2] = ["floor", "rulebook"];
    /// Small, so that the largest file needs four.
    const SMALL: u64 = 100;

    fn bytes(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + i / 251) as u8 ^ seed).collect()
    }

    /// What Old has. The Rulebook has no records, and so an empty folder.
    fn records() -> BTreeMap<String, Vec<u8>> {
        let all = [
            ("floor/store.db", bytes(350, 1)),
            ("floor/lessons.json", vec![]),
            ("floor/files/run-1/\u{fc}.png", bytes(100, 2)),
            ("floor/files/run-1/same.png", bytes(100, 2)),
            ("calls/calls.db", bytes(120, 3)),
        ];
        all.map(|(n, b)| (n.to_owned(), b)).into()
    }

    /// The numbers of a move or a copy.
    fn number(n: u8) -> String {
        format!("{n:032x}")
    }

    fn sent(copy: u8, all: &BTreeMap<String, Vec<u8>>) -> Sent {
        let of = |tool: &str| Records {
            tool: tool.into(),
            title: tool.into(),
            version: None,
            rows: BTreeMap::new(),
            files: all
                .iter()
                .filter_map(|(name, b)| {
                    let name = name.strip_prefix(&format!("{tool}/"))?.to_owned();
                    let sha256 = sha256_of(&**b).unwrap();
                    Some((
                        name,
                        Seen {
                            bytes: b.len() as u64,
                            sha256,
                        },
                    ))
                })
                .collect(),
        };
        Sent {
            id: number(1),
            copy: number(copy),
            records: TOOLS.map(of).into(),
            calls: of(CALLS),
            says: vec![],
        }
    }

    /// Every file below, with what is in it.
    fn tree(at: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, at: &Path, all: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(at).into_iter().flatten() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(root, &p, all);
                } else {
                    let name = p.strip_prefix(root).unwrap().to_str().unwrap();
                    all.insert(name.into(), std::fs::read(&p).unwrap());
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(at, at, &mut all);
        all
    }

    fn end(says: &[u8]) -> End {
        End(Cursor::new(says.into()), Arc::default())
    }

    type Changes = fn(&Fetch, Vec<u8>) -> Vec<u8>;

    struct Old {
        list: List,
        at: PathBuf,
        link: Arc<Link>,
        asked: Mutex<Vec<Fetch>>,
        /// What becomes of an answer on its way.
        changes: Changes,
    }

    impl Old {
        fn at(dir: &Path, copy: u8, all: &BTreeMap<String, Vec<u8>>) -> Old {
            let at = dir.join("old").join(number(copy));
            for (name, b) in all {
                let to = at.join(name);
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                std::fs::write(to, b).unwrap();
            }
            Old {
                list: List::new(sent(copy, all), &TOOLS).unwrap(),
                at,
                link: Arc::default(),
                asked: Mutex::default(),
                changes: |_, says| says,
            }
        }
        fn breaks_after(&self, left: Option<usize>) {
            self.asked.lock().unwrap().clear();
            self.link.breaks_after(left);
        }
        fn asked(&self) -> Vec<Fetch> {
            self.asked.lock().unwrap().clone()
        }
        /// Bytes of files that New has read.
        fn came(&self) -> usize {
            self.link.0.lock().unwrap().behind
        }
        fn answer(&self, said: &[u8]) -> Option<Vec<u8>> {
            let line: Value = serde_json::from_slice(said).ok()?;
            assert_eq!(line["move"]["id"], *self.list.sent.id);
            let ask: Fetch = serde_json::from_value(line["move"]["fetch"].clone()).unwrap();
            let mut to = end(b"");
            give_piece(&self.list, &self.at, &ask, &mut to, SMALL).unwrap();
            let hears = (self.changes)(&ask, to.1.lock().unwrap().clone());
            self.asked.lock().unwrap().push(ask);
            Some(hears)
        }
    }

    fn fetch(old: &Arc<Old>, home: &Path, earlier: &[PathBuf], step: Step) -> Result<()> {
        let mut open = to(old);
        Fetching::with(home, &old.list, earlier, SMALL, step)?.run(&mut open)
    }

    /// Opens streams to it.
    fn to(old: &Arc<Old>) -> impl FnMut() -> std::result::Result<Box<dyn Stream>, Refused> {
        let old = old.clone();
        move || {
            let (link, old) = (old.link.clone(), old.clone());
            let answers = Arc::new(move |said: &[u8]| old.answer(said));
            Ok(Box::new(Wire::new(link, answers)))
        }
    }

    const FINE: Step = &|_| Ok(());

    fn world() -> (tempfile::TempDir, PathBuf, Arc<Old>) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let old = Arc::new(Old::at(dir.path(), 2, &records()));
        (dir, home, old)
    }

    /// Whatever stopped it: what has a name of the list has its content, too, and nothing says that the copy was checked. Gives the bytes
    /// that it has, whole files and parts.
    fn nothing_looks_whole(at: &Path) -> usize {
        let all = records();
        let mut has = 0;
        for (name, b) in tree(at) {
            has += b.len();
            if !name.starts_with(PARTS) {
                assert_eq!(all.get(&name), Some(&b), "{name}");
            }
        }
        has
    }

    fn whole(at: &Path) {
        assert_eq!(tree(at), records());
        assert!(at.join("rulebook").is_dir() && !at.join(PARTS).exists());
    }

    fn all_bytes() -> usize {
        records().values().map(Vec::len).sum()
    }

    // ------------------------------------------------------------ the list

    fn taken(id: &str, offer: &Offer, text: &[u8]) -> (std::result::Result<List, Refused>, Value) {
        let stream = end(text);
        let said = stream.1.clone();
        let stream: Box<dyn Stream> = Box::new(stream);
        let list = take_offer(id, offer, &TOOLS, &mut BufReader::new(stream));
        let said = serde_json::from_slice(&said.lock().unwrap()).unwrap();
        (list, said)
    }

    fn offer_of(sent: &Sent) -> (Offer, Vec<u8>) {
        let text = serde_json::to_vec(sent).unwrap();
        let offer = Offer {
            copy: sent.copy.clone(),
            trial: false,
            bytes: text.len() as u64,
            sha256: sha256_of(&*text).unwrap(),
        };
        (offer, text)
    }

    #[test]
    fn a_list_arrives_whole_or_not_at_all() {
        let good = sent(2, &records());
        let (offer, text) = offer_of(&good);
        let (list, said) = taken(&good.id, &offer, &text);
        let list = list.unwrap();
        assert_eq!((list.sent(), &list.text), (&good, &text));
        assert_eq!(said, json!({ "offer": true }));
        // The same bytes as in `ready.json`, see `Sent::sum`.
        assert_eq!(offer.sha256, sha256_of(&*list.text).unwrap());

        for n in (0..text.len()).step_by(17).chain([text.len() - 1]) {
            let (no, said) = taken(&good.id, &offer, &text[..n]);
            assert_eq!(no.unwrap_err().code, Code::Unavailable, "{n}");
            assert_eq!(said["refused"]["code"], "unavailable");
            let mut other = text.clone();
            other[n] ^= 1;
            assert!(taken(&good.id, &offer, &other).0.is_err(), "{n}");
        }
        let no = |id: &str, offer: &Offer, text: &[u8]| taken(id, offer, text).0.unwrap_err().code;
        assert_eq!(no(&number(9), &offer, &text), Code::Malformed);
        let other = Offer {
            copy: number(9),
            ..offer.clone()
        };
        assert_eq!(no(&good.id, &other, &text), Code::Malformed);
        let long = Offer {
            bytes: PIECE + 1,
            ..offer.clone()
        };
        assert_eq!(no(&good.id, &long, &text), Code::TooLarge);
        // Something that this version does not know.
        let more = String::from_utf8(text)
            .unwrap()
            .replacen('{', "{\"new\":1,", 1);
        let sha256 = sha256_of(more.as_bytes()).unwrap();
        let more_offer = Offer {
            bytes: more.len() as u64,
            sha256,
            ..offer
        };
        assert_eq!(no(&good.id, &more_offer, more.as_bytes()), Code::Malformed);
    }

    #[test]
    fn one_bad_name_and_the_whole_list_is_refused() {
        let with = |more: &[&str]| {
            let mut s = sent(2, &records());
            for name in more {
                let seen = Seen {
                    bytes: 1,
                    sha256: "a".repeat(64),
                };
                s.records[0].files.insert((*name).into(), seen);
            }
            s
        };
        let refused = |s: &Sent, what: &str| {
            assert!(List::new(s.clone(), &TOOLS).is_err(), "{what}");
            let (offer, text) = offer_of(s);
            assert!(taken(&s.id, &offer, &text).0.is_err(), "{what}");
        };
        for good in [
            "a.png",
            "files/run-1/b.png",
            "files/run-2/\u{fc}.png",
            "..a",
        ] {
            assert!(List::new(with(&[good]), &TOOLS).is_ok(), "{good}");
        }
        for bad in [
            "",
            "/etc/x",
            "..",
            "../x",
            "files/../../x",
            "./x",
            "files//x",
            "files/",
            "a\nb",
            // The same as one that is there: by capitals, by the way an accent is written, or as a file and a folder.
            "STORE.db",
            "files/run-1/u\u{308}.png",
            "files/run-1/\u{dc}.png",
            "Files/x",
            "files",
            "store.db/x",
        ] {
            refused(&with(&[bad]), bad);
        }
        refused(&with(&["a/b", "A"]), "a folder and a file");
        let long = "x/".repeat(16) + "x";
        refused(&with(&[&long]), "too many folders");

        type Change = fn(&mut Sent);
        let changes: [(&str, Change); 11] = [
            ("another tool", |s| s.records[1].tool = "../x".into()),
            ("a tool twice", |s| s.records[1].tool = "floor".into()),
            ("a tool more", |s| s.records.push(s.records[1].clone())),
            ("a tool less", |s| drop(s.records.pop())),
            ("no calls", |s| s.calls.tool = "floor".into()),
            ("no number of a copy", |s| s.copy = "../../x".into()),
            ("no number of a move", |s| s.id = "x".into()),
            ("a path as SHA-256", |s| {
                s.records[0].files.get_mut("store.db").unwrap().sha256 = "../../../x".into();
            }),
            ("a SHA-256 in capitals", |s| {
                s.records[0].files.get_mut("store.db").unwrap().sha256 = "A".repeat(64);
            }),
            ("too large", |s| {
                s.records[0].files.get_mut("store.db").unwrap().bytes = MOST;
            }),
            ("a sum that runs over", |s| {
                s.calls.files.get_mut("calls.db").unwrap().bytes = u64::MAX;
            }),
        ];
        for (what, change) in changes {
            let mut s = with(&[]);
            change(&mut s);
            refused(&s, what);
        }
    }

    #[test]
    fn a_list_of_too_many_files_is_refused() {
        // Each with a folder of its own, in two tools.
        let of = |n: usize| {
            let mut s = sent(2, &BTreeMap::new());
            let seen = Seen {
                bytes: 0,
                sha256: "a".repeat(64),
            };
            for i in 0..n {
                s.records[i % 2]
                    .files
                    .insert(format!("{i}/x"), seen.clone());
            }
            List::new(s, &TOOLS)
        };
        assert!(of(MANY / 2).is_ok());
        assert!(of(MANY / 2 + 1).is_err());
    }

    #[test]
    fn old_hears_what_new_says_to_its_offer() {
        let list = List::new(sent(2, &records()), &TOOLS).unwrap();
        let mut stream = end(b"{\"offer\":true}\n");
        assert_eq!(offer(&list, true, &mut stream), Ok(()));
        let said = stream.1.lock().unwrap().clone();
        let line = said.iter().position(|b| *b == b'\n').unwrap();
        let (line, text) = said.split_at(line + 1);
        let line: Value = serde_json::from_slice(line).unwrap();
        assert_eq!(line["move"]["id"], *list.sent.id);
        let said: Offer = serde_json::from_value(line["move"]["offer"].clone()).unwrap();
        assert!(said.trial);
        assert_eq!(taken(&list.sent.id, &said, text).0, Ok(list.clone()));

        let hears = |says: &[u8]| offer(&list, true, &mut end(says)).unwrap_err();
        for n in 0..14 {
            assert!(
                matches!(hears(&b"{\"offer\":true}\n"[..n]), Stop::Cut(_)),
                "{n}"
            );
        }
        for wrong in ["{\"offer\":false}\n", "{}\n", "x\n", &" ".repeat(LINE + 1)] {
            assert_eq!(hears(wrong.as_bytes()), not_agreed());
        }
        let no = "{\"refused\":{\"code\":\"moving\",\"text\":\"No\\u001b.\"}}\n";
        let (code, text) = ("moving".into(), "No.".into());
        assert_eq!(hears(no.as_bytes()), Stop::Refused { code, text });
    }

    // ------------------------------------------------------------ the files

    #[test]
    fn a_copy_arrives_in_pieces_and_a_second_time_nothing_is_fetched() {
        let (_dir, home, old) = world();
        fetch(&old, &home, &[], FINE).unwrap();
        let at = old.list.folder(&home);
        whole(&at);
        let store = |f: &&Fetch| old.list.files[f.file].0 == "floor/store.db";
        let from: Vec<_> = old.asked().iter().filter(store).map(|f| f.from).collect();
        assert_eq!(from, [0, 100, 200, 300]);

        old.breaks_after(None);
        fetch(&old, &home, &[], FINE).unwrap();
        whole(&at);
        assert_eq!(old.asked(), []);
        // One that is not right any more is not taken for it, also with the same length.
        std::fs::write(at.join("floor/store.db"), bytes(350, 9)).unwrap();
        fetch(&old, &home, &[], FINE).unwrap();
        whole(&at);
        assert_eq!(old.asked().len(), 4);
    }

    #[test]
    fn a_cut_anywhere_and_it_goes_on_at_the_byte_that_it_has() {
        let (_dir, home, old) = world();
        fetch(&old, &home, &[], FINE).unwrap();
        let (edges, total) = {
            let link = old.link.0.lock().unwrap();
            (link.edges.clone(), link.all)
        };
        // Eight exchanges, each with the end of the question and that of the line of the answer.
        assert_eq!(edges.len(), 16);
        let mut cuts: Vec<_> = (0..total).step_by(13).collect();
        cuts.extend(edges.iter().flat_map(|e| [e.saturating_sub(1), *e, e + 1]));
        cuts.retain(|c| *c < total);
        for cut in cuts {
            std::fs::remove_dir_all(home.join("incoming")).unwrap();
            old.breaks_after(Some(cut));
            let e = fetch(&old, &home, &[], FINE).unwrap_err();
            assert!(matches!(e, Stop::Cut(_)), "{cut}: {e:?}");
            let came = old.came();
            assert_eq!(nothing_looks_whole(&old.list.folder(&home)), came, "{cut}");
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&old.list.folder(&home));
            // Not one byte twice.
            assert_eq!(came + old.came(), all_bytes(), "{cut}");
        }
    }

    #[test]
    fn after_a_cut_the_same_one_can_go_on() {
        let (_dir, home, old) = world();
        old.breaks_after(Some(400));
        let mut open = to(&old);
        let mut f = Fetching::with(&home, &old.list, &[], SMALL, FINE).unwrap();
        assert!(matches!(f.run(&mut open), Err(Stop::Cut(_))));
        // Another one, while this one could still be writing.
        let second = Fetching::with(&home, &old.list, &[], SMALL, FINE);
        assert!(matches!(second.err(), Some(Stop::Disk(_))));
        let mut none = || Err(Refused::new(Code::Unavailable, "No link"));
        assert!(matches!(f.run(&mut none), Err(Stop::Cut(_))));
        old.link.0.lock().unwrap().left = None;
        f.run(&mut open).unwrap();
        whole(&old.list.folder(&home));
        assert_eq!(old.came(), all_bytes());
        // As when a program was just started: it has the locked folder open for a moment longer.
        drop(f);
        let f = Fetching::with(&home, &old.list, &[], SMALL, FINE).unwrap();
        let program = f.alone.try_clone().unwrap();
        drop(f);
        let f = Fetching::with(&home, &old.list, &[], SMALL, FINE);
        assert!(f.is_ok());
        drop(program);
    }

    #[test]
    fn a_wrong_file_is_fetched_once_more_and_never_kept() {
        let (_dir, home, mut old) = world();
        let store = |old: &Old| old.list.files.iter().position(|f| f.0 == "floor/store.db");
        let n = store(&old).unwrap();
        assert_eq!(n, 3);
        // One changed byte in the last piece, each time.
        Arc::get_mut(&mut old).unwrap().changes = |ask, mut says| {
            if (ask.file, ask.from) == (3, 300) {
                *says.last_mut().unwrap() ^= 1;
            }
            says
        };
        let e = fetch(&old, &home, &[], FINE).unwrap_err();
        assert_eq!(e, Stop::Wrong("floor/store.db".into()));
        let from = |old: &Old| -> Vec<_> {
            let asked = old.asked();
            asked
                .iter()
                .filter(|f| f.file == n)
                .map(|f| f.from)
                .collect()
        };
        assert_eq!(from(&old), [0, 100, 200, 300, 0, 100, 200, 300]);
        let at = old.list.folder(&home);
        nothing_looks_whole(&at);
        assert!(!at.join("floor/store.db").exists());
        assert_eq!(tree(&at.join(PARTS)), BTreeMap::new());

        // As after a power cut: the right length and the wrong bytes. And one that is too long.
        Arc::get_mut(&mut old).unwrap().changes = |_, says| says;
        for len in [350, 351] {
            let part = at.join(PARTS).join(&old.list.files[n].1.sha256);
            std::fs::create_dir_all(part.parent().unwrap()).unwrap();
            std::fs::write(&part, vec![0; len]).unwrap();
            let _ = std::fs::remove_file(at.join("floor/store.db"));
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&at);
            assert_eq!(from(&old), [0, 100, 200, 300]);
        }
    }

    #[test]
    fn a_stream_that_ends_too_early_is_a_cut() {
        let (_dir, home, mut old) = world();
        // Without an error, as from an app that ends.
        Arc::get_mut(&mut old).unwrap().changes = |ask, mut says| {
            if (ask.file, ask.from) == (3, 100) {
                says.truncate(says.len() - 30);
            }
            says
        };
        let e = fetch(&old, &home, &[], FINE).unwrap_err();
        assert!(matches!(e, Stop::Cut(_)), "{e:?}");
        let came = old.came();
        assert_eq!(nothing_looks_whole(&old.list.folder(&home)), came);
        old.breaks_after(None);
        fetch(&old, &home, &[], FINE).unwrap();
        assert_eq!(old.asked()[0].from, 170);
        assert_eq!(came + old.came(), all_bytes());
        whole(&old.list.folder(&home));
    }

    #[test]
    fn a_wrong_size_is_refused() {
        let (_dir, home, mut old) = world();
        // Old says another size than it was asked for.
        let answers: [Changes; 4] = [
            |_, _| b"{\"fetch\":{\"bytes\":0}}\n".to_vec(),
            |_, _| [&b"{\"fetch\":{\"bytes\":101}}\n"[..], &[0; 101]].concat(),
            |_, _| b"{\"fetch\":{\"bytes\":-1}}\n".to_vec(),
            |_, _| b"{\"fetch\":true}\n".to_vec(),
        ];
        for changes in answers {
            Arc::get_mut(&mut old).unwrap().changes = changes;
            assert_eq!(fetch(&old, &home, &[], FINE), Err(not_agreed()));
            assert_eq!(nothing_looks_whole(&old.list.folder(&home)), 0);
        }
        // Its file is not the one in the list any more.
        Arc::get_mut(&mut old).unwrap().changes = |_, says| says;
        std::fs::write(old.at.join("floor/store.db"), bytes(349, 1)).unwrap();
        let Err(Stop::Refused { code, text }) = fetch(&old, &home, &[], FINE) else {
            panic!("not refused")
        };
        assert_eq!(code, "unavailable");
        assert!(text.contains("floor/store.db"), "{text}");
        nothing_looks_whole(&old.list.folder(&home));
    }

    #[test]
    fn old_gives_only_what_is_in_the_list() {
        let (dir, _home, old) = world();
        let copy = || old.list.sent.copy.clone();
        let says = |ask: Fetch| {
            let mut to = end(b"");
            give_piece(&old.list, &old.at, &ask, &mut to, SMALL).unwrap();
            let said = to.1.lock().unwrap();
            String::from_utf8_lossy(&said).into_owned()
        };
        let good = Fetch {
            copy: copy(),
            file: 3,
            from: 349,
        };
        assert!(says(good.clone()).starts_with("{\"fetch\":{\"bytes\":1}}\n"));
        for bad in [
            Fetch {
                copy: number(9),
                ..good.clone()
            },
            Fetch {
                file: 5,
                ..good.clone()
            },
            Fetch {
                from: 350,
                ..good.clone()
            },
            Fetch {
                from: u64::MAX,
                ..good.clone()
            },
        ] {
            assert!(says(bad).contains("malformed"));
        }
        let store = old.at.join("floor/store.db");
        std::fs::rename(&store, dir.path().join("elsewhere")).unwrap();
        symlink(dir.path().join("elsewhere"), &store).unwrap();
        assert!(says(good).contains("unavailable"));
    }

    #[test]
    fn what_an_earlier_copy_has_is_not_fetched_again() {
        let (dir, home, old) = world();
        fetch(&old, &home, &[], FINE).unwrap();
        let earlier = [
            home.join("incoming").join(number(7)),
            old.list.folder(&home),
        ];
        let mut now = records();
        now.insert("floor/lessons.json".into(), bytes(10, 4));
        now.insert("floor/store.db".into(), bytes(350, 5));
        let next = Arc::new(Old::at(dir.path(), 3, &now));
        // The same name and size, and something else in it: only its SHA-256 says so.
        fetch(&next, &home, &earlier, FINE).unwrap();
        assert_eq!(tree(&next.list.folder(&home)), now);
        assert_eq!(next.came(), 360);
        whole(&old.list.folder(&home));
    }

    #[test]
    fn the_copy_does_not_count_as_checked_before_anything_is_written() {
        let (_dir, home, old) = world();
        let at = old.list.folder(&home);
        std::fs::create_dir_all(&at).unwrap();
        let ready = at.join("ready.json");
        std::fs::write(&ready, "{}").unwrap();
        // Not even the folder for the parts is there then.
        let step = |_: &str| -> std::io::Result<()> {
            assert_eq!(std::fs::read_dir(&at).unwrap().count(), 0);
            Err(ErrorKind::StorageFull.into())
        };
        assert!(matches!(fetch(&old, &home, &[], &step), Err(Stop::Disk(_))));
        assert!(!ready.exists());
    }

    #[test]
    fn a_link_in_the_way_or_a_disk_without_room_and_nothing_is_written() {
        let (dir, home, old) = world();
        let other = dir.path().join("other");
        let at = old.list.folder(&home);
        for (link, folder) in [
            (home.join("incoming"), true),
            (at.clone(), true),
            (at.join("floor"), true),
            (at.join(PARTS), true),
            (at.join("floor/store.db"), false),
        ] {
            std::fs::create_dir(&other).unwrap();
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            let to = if folder {
                other.clone()
            } else {
                other.join("x")
            };
            symlink(to, &link).unwrap();
            let e = fetch(&old, &home, &[], FINE).unwrap_err();
            let Stop::Disk(why) = e else { panic!("{e:?}") };
            assert!(why.ends_with("is a link"), "{why}");
            assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
            assert_eq!(old.asked(), []);
            std::fs::remove_file(&link).unwrap();
            std::fs::remove_dir(&other).unwrap();
            let _ = std::fs::remove_dir_all(home.join("incoming"));
        }
        // More than any disk has.
        let mut s = sent(2, &records());
        s.records[0].files.get_mut("store.db").unwrap().bytes = MOST / 2;
        let list = List::new(s, &TOOLS).unwrap();
        let e = Fetching::begin(&home, &list, &[]).err();
        assert!(matches!(e, Some(Stop::Disk(_))), "{e:?}");
        assert!(!home.join("incoming").exists());
    }

    /// Each write is refused once, as on a full disk, and then it goes on.
    #[test]
    fn a_failure_at_any_step_leaves_nothing_that_looks_whole() {
        let (_dir, home, old) = world();
        let names = RefCell::new(vec![]);
        let at = old.list.folder(&home);
        for n in 0.. {
            let left = Cell::new(n);
            let step = |name: &str| {
                if left.get() == 0 {
                    names.borrow_mut().push(name.to_owned());
                    return Err(ErrorKind::StorageFull.into());
                }
                left.set(left.get() - 1);
                Ok(())
            };
            old.breaks_after(None);
            let done = fetch(&old, &home, &[], &step);
            if done.is_ok() {
                break;
            }
            assert!(matches!(done, Err(Stop::Disk(_))));
            let came = old.came();
            // What a read brought before the failure is written, all of it.
            assert_eq!(nothing_looks_whole(&at), came, "{n}");
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&at);
            assert_eq!(came + old.came(), all_bytes(), "{n}");
            std::fs::remove_dir_all(home.join("incoming")).unwrap();
        }
        let names = names.into_inner();
        for step in [
            "not ready",
            "folder",
            "looked at earlier copies",
            "part open",
            "some written",
            "piece",
            "compared",
            "in its place",
            "all there",
        ] {
            assert!(names.iter().any(|n| n == step), "{step}");
        }
    }

    // ------------------------------------------------------------ a program of its own

    const CHILD: &str = "MILLRYTE_TEST_FETCHES";

    /// Not a test by itself: the two below start it. It kills itself after so many steps, or may write no file longer than so many bytes.
    #[test]
    #[ignore = "started by other tests"]
    fn fetches() {
        let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) else {
            return;
        };
        let number_of = |name| std::env::var(name).ok().and_then(|n| n.parse::<u64>().ok());
        let old = Arc::new(Old::at(&dir, 2, &records()));
        if let Some(most) = number_of("MOST") {
            let l = libc::rlimit {
                rlim_cur: most,
                rlim_max: most,
            };
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &l), 0);
            }
        }
        let left = Cell::new(number_of("STEPS").unwrap_or(u64::MAX));
        let step = |_: &str| {
            if left.get() == 0 {
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                loop {
                    std::thread::park();
                }
            }
            left.set(left.get() - 1);
            Ok(())
        };
        let done = fetch(&old, &dir.join("home"), &[], &step);
        std::fs::write(dir.join("said"), format!("{done:?}")).unwrap();
    }

    /// Gives what it said. `None`: it was killed.
    fn child(dir: &Path, name: &str, n: u64) -> Option<String> {
        let _ = std::fs::remove_file(dir.join("said"));
        let ended = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fetching::tests::fetches"])
            .env(CHILD, dir)
            .env(name, n.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let said = std::fs::read_to_string(dir.join("said")).ok();
        assert_eq!(ended.success(), said.is_some(), "{ended}");
        said
    }

    #[test]
    fn killed_between_any_two_steps_it_goes_on() {
        let (dir, home, old) = world();
        let at = old.list.folder(&home);
        let mut killed = 0;
        while child(dir.path(), "STEPS", killed).is_none() {
            let has = nothing_looks_whole(&at);
            old.breaks_after(None);
            fetch(&old, &home, &[], FINE).unwrap();
            whole(&at);
            assert_eq!(has + old.came(), all_bytes(), "{killed}");
            std::fs::remove_dir_all(home.join("incoming")).unwrap();
            killed += 1;
        }
        whole(&at);
        assert!(killed > 30, "only {killed}");
    }

    /// macOS itself refuses in the middle of a write: some of its bytes are there, and the others are not.
    #[test]
    fn a_write_that_ends_in_the_middle_goes_on_there() {
        let (dir, home, old) = world();
        let said = child(dir.path(), "MOST", 210).unwrap();
        assert!(said.starts_with("Err(Disk("), "{said}");
        let at = old.list.folder(&home);
        nothing_looks_whole(&at);
        let part = at.join(PARTS).join(&old.list.files[3].1.sha256);
        assert_eq!(
            std::fs::read(part).unwrap(),
            records()["floor/store.db"][..210]
        );
        fetch(&old, &home, &[], FINE).unwrap();
        whole(&at);
        assert_eq!(old.asked()[0].from, 210);
    }

    // ------------------------------------------------------------ two sides at once

    #[test]
    fn over_a_real_stream_with_both_sides_at_work() {
        let (_dir, home, old) = world();
        std::thread::scope(|s| {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let offers = s.spawn(|| offer(&old.list, false, &mut Socket(ours)));
            let mut theirs: BufReader<Box<dyn Stream>> = BufReader::new(Box::new(Socket(theirs)));
            let line = |from: &mut BufReader<Box<dyn Stream>>| -> Value {
                let mut line = String::new();
                from.read_line(&mut line).unwrap();
                serde_json::from_str::<Value>(&line).unwrap()["move"].clone()
            };
            let said = line(&mut theirs);
            let offered: Offer = serde_json::from_value(said["offer"].clone()).unwrap();
            let id = said["id"].as_str().unwrap();
            let list = take_offer(id, &offered, &TOOLS, &mut theirs).unwrap();
            assert_eq!(offers.join().unwrap(), Ok(()));

            let old = &old;
            let mut open = || -> std::result::Result<Box<dyn Stream>, Refused> {
                let (ours, theirs) = UnixStream::pair().unwrap();
                s.spawn(move || {
                    let mut from: BufReader<Box<dyn Stream>> =
                        BufReader::new(Box::new(Socket(theirs)));
                    let ask = serde_json::from_value(line(&mut from)["fetch"].clone()).unwrap();
                    give(&old.list, &old.at, &ask, &mut **from.get_mut()).unwrap();
                });
                Ok(Box::new(Socket(ours)))
            };
            let mut f = Fetching::begin(&home, &list, &[]).unwrap();
            f.run(&mut open).unwrap();
            whole(&list.folder(&home));
        });
    }
}
