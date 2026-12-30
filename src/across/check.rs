//! The one check of part 3: whatever another Mac wants to have run here goes through [`Check::call`].
//!
//! **Only this file can make an [`Allowed`]**, and what starts a tool for another Mac takes nothing else. So there is no second way in,
//! and the words that were checked are the words that the tool gets.

pub use super::asks::LINE;
use super::asks::{can_be_a_name, wrong_with};
use super::folder::Folder;
use super::list::{out, How, Lists, Page, Takes, Unlisted};
use super::request::{announces_a_body, Asked, Header, CHANGES, READS};
use serde::de::{Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The longest that a call may wait for its start. An agent has given up by then.
const START_WITHIN: u64 = 60;
/// The most that the line of a page, or of a change on one, may take. The tools take no more either.
pub(super) const PAGE: usize = 64 << 10;
/// The largest body of a change on a page. None of the tools takes more.
pub(super) const BODY: u64 = 4 << 20;
/// The files of one call: how many bytes together, and how many files.
pub(super) const FILES: (u64, usize) = (64 << 20, 1000);
/// The folders that these are in.
const FOLDERS: usize = 2000;

/// The words for programs, part 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NotAllowed,
    NotApproved,
    SignOff,
    Updating,
    Moving,
    File,
    TooLarge,
    UnknownKind,
    Malformed,
    Unavailable,
    /// The Millrytes of the two Macs do not fit together.
    Versions,
    /// While the records move, part 11: it has no whole copy with this number.
    NoCopy,
    /// Only between two programs of one Mac: it has joined another one than the one this is for.
    OtherMac,
}

/// Nothing was done, and the text says so. Only where the number of a call was not read, it says that this call was not taken now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refused {
    pub code: Code,
    pub text: String,
}

impl Refused {
    pub fn new(code: Code, why: impl std::fmt::Display) -> Refused {
        let text = format!("{why}. Nothing was done.");
        Refused { code, text }
    }

    pub fn line(&self) -> String {
        json!({ "refused": self }).to_string()
    }
}

/// The longest request for a sign-in.
const ASKS: usize = 4 << 10;

/// What the user has approved about another Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mac {
    pub name: String,
    pub sign_off: bool,
}

/// The approved Macs. The link has them.
pub trait Approved {
    /// Runs `f` only if this Mac is approved, and as one step with that: it cannot be removed before `f` has ended. `f` must not call this.
    fn while_approved<T>(&self, id: &str, f: impl FnOnce(&Mac) -> T) -> Option<T>;
}

#[derive(Deserialize)]
struct Call {
    number: String,
    kind: String,
    tool: String,
    command: Option<String>,
    args: Option<Vec<Vec<Value>>>,
    arguments: Option<Value>,
    stdin: Option<usize>,
    start_within: u64,
    #[serde(deserialize_with = "object")]
    from: From,
    #[serde(default)]
    files: Vec<Named>,
}

/// A file that follows the line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub name: String,
    pub size: u64,
    /// When it was last changed, in seconds since 1970.
    pub modified: i64,
}

#[derive(Deserialize)]
struct Named(#[serde(deserialize_with = "object")] Sent);

/// What follows the line of a call, and where in its folder each file belongs. **Every argument with files has a folder of its own there**,
/// named after its place in `args`, so that no two of them meet.
#[derive(Debug, Default)]
pub struct Incoming {
    /// These have to be there, also without a file in them.
    pub folders: Vec<String>,
    /// In the order in which they come, each with its path in the folder.
    pub files: Vec<(String, Sent)>,
    /// How many seconds the tool may take to start, from when the line arrived.
    pub start_within: u64,
    /// The path of the file that is standard input.
    stdin: Option<String>,
    /// The words of the command that name one of these: which word, and where in it the folder of the call belongs.
    words: Vec<(usize, usize)>,
    /// An agent tool. Its agent gives up after `start_within`, also while files are still coming.
    pub for_an_agent: bool,
    /// The paths for the arguments of an agent tool that are files, in their order.
    arguments: Vec<String>,
    /// The folder in it that the tool writes to, and which folder may come out of that: `docs/desk/*`.
    pub out: Option<(String, String)>,
}

impl Incoming {
    /// How many folders have to be made for it.
    pub fn many_folders(&self) -> usize {
        let mut all: BTreeSet<&str> = self.folders.iter().map(String::as_str).collect();
        for (mut at, _) in self.files.iter().map(|(at, f)| (at.as_str(), f)) {
            while let Some(end) = at.rfind('/') {
                at = &at[..end];
                // Then those that it is in are there, too.
                if !all.insert(at) {
                    break;
                }
            }
        }
        all.len()
    }
}

/// A line: an object with one field, its kind, and what that has. **What a type does not name is passed over and never kept.** Read into
/// values, a line can take a hundred times its own size.
pub(crate) struct Line<T>(pub String, pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Line<T> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct One<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for One<T> {
            type Value = Line<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object with one field")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut all: M) -> Result<Line<T>, M::Error> {
                let one = all.next_entry()?;
                let (kind, with) = one.ok_or_else(|| M::Error::custom("nothing in it"))?;
                match all.next_key::<IgnoredAny>()? {
                    None => Ok(Line(kind, with)),
                    Some(_) => Err(M::Error::custom("more than one field")),
                }
            }
        }
        from.deserialize_map(One(std::marker::PhantomData))
    }
}

/// Reads it from an object with named fields only. By itself serde takes a list, too, with the values in the order of the fields.
pub(crate) fn object<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    from: D,
) -> Result<T, D::Error> {
    struct Named<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Named<T> {
        type Value = T;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<M: MapAccess<'de>>(self, all: M) -> Result<T, M::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(all))
        }
    }
    from.deserialize_map(Named(std::marker::PhantomData))
}

/// How many bytes something would take as a [`Value`], at least as many as it does. Nothing of it is kept while it is counted.
#[derive(Default)]
struct Weight(usize);

/// Of one value, where it stands. What it has besides is counted on top.
const VALUE: usize = 32;

impl<'de> Deserialize<'de> for Weight {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Weight, D::Error> {
        struct Scale;
        impl<'de> Visitor<'de> for Scale {
            type Value = Weight;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("anything")
            }
            fn visit_unit<E>(self) -> Result<Weight, E> {
                Ok(Weight(0))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Weight, E> {
                Ok(Weight(0))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Weight, E> {
                Ok(Weight(0))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Weight, E> {
                Ok(Weight(0))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Weight, E> {
                Ok(Weight(0))
            }
            fn visit_str<E>(self, s: &str) -> Result<Weight, E> {
                Ok(Weight(text(s)))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut all: S) -> Result<Weight, S::Error> {
                let (mut n, mut sum) = (0, 0);
                while let Some(Weight(one)) = all.next_element()? {
                    (n, sum) = (n + 1, sum + one);
                }
                // A list that grows takes twice as much each time, and four places at first.
                Ok(Weight(sum + if n == 0 { 0 } else { VALUE * 2 * n.max(2) }))
            }
            fn visit_map<M: MapAccess<'de>>(self, mut all: M) -> Result<Weight, M::Error> {
                let (mut n, mut sum) = (0, 0);
                while let Some((Name(name), Weight(one))) = all.next_entry()? {
                    (n, sum) = (n + 1, sum + name + one);
                }
                // In parts with room for eleven names, which can be less than half full, and what holds those together.
                Ok(Weight(sum + if n == 0 { 0 } else { 768 * (n / 5 + 1) }))
            }
        }
        from.deserialize_any(Scale)
    }
}

/// The room for a text.
fn text(s: &str) -> usize {
    if s.is_empty() {
        0
    } else {
        s.len().next_multiple_of(16)
    }
}

/// The name of a field, as the room that it takes.
struct Name(usize);

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Name, D::Error> {
        struct Reads;
        impl Visitor<'_> for Reads {
            type Value = Name;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a name")
            }
            fn visit_str<E>(self, s: &str) -> Result<Name, E> {
                Ok(Name(text(s)))
            }
        }
        from.deserialize_str(Reads)
    }
}

/// How much a call takes here once it is read. **Only one that has a weight may go on to the check**, so that nothing large is ever made of a
/// small line.
pub(super) fn weight(line: &[u8]) -> Result<usize, Refused> {
    fits(line)?;
    #[derive(Deserialize)]
    struct Heavy {
        #[serde(default)]
        args: Weight,
        #[serde(default)]
        arguments: Weight,
        #[serde(default)]
        files: Weight,
    }
    #[derive(Deserialize)]
    struct Whole(#[serde(deserialize_with = "object")] Heavy);
    let Line(_, Whole(all)) = serde_json::from_slice::<Line<Whole>>(line).map_err(unreadable)?;
    // All other fields together are texts, and no longer than the line.
    Ok(line.len() + all.args.0 + all.arguments.0 + all.files.0)
}

fn fits(line: &[u8]) -> Result<(), Refused> {
    if line.len() > LINE {
        return Err(Refused::new(Code::TooLarge, "The call is too large"));
    }
    Ok(())
}

fn unreadable(_: serde_json::Error) -> Refused {
    malformed("The call cannot be read")
}

/// What kind of line it is. `None` if it cannot be read.
pub(super) fn kind(line: &[u8]) -> Option<String> {
    let line = serde_json::from_slice::<Line<IgnoredAny>>(line).ok()?;
    Some(line.0)
}

/// The number in a call, whatever else is wrong with it. `None` if there is none that can be one.
pub(super) fn number_in(line: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Of {
        number: String,
    }
    #[derive(Deserialize)]
    struct Named(#[serde(deserialize_with = "object")] Of);
    let Line(_, Named(of)) = serde_json::from_slice::<Line<Named>>(line).ok()?;
    is_number(&of.number).then_some(of.number)
}

/// Whether a call is a change on a page. If that cannot be read, it is none, and the check of a call says what is wrong.
pub(super) fn changes_a_page(line: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Kind {
        kind: String,
    }
    #[derive(Deserialize)]
    struct Named(#[serde(deserialize_with = "object")] Kind);
    serde_json::from_slice::<Line<Named>>(line).is_ok_and(|l| l.1 .0.kind == "page")
}

/// What the other Mac says about its agent. A claim. If it names a Mac, that is not even read.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
struct From {
    project: Option<String>,
    workspace: Option<String>,
    session: Option<String>,
    #[serde(default, deserialize_with = "object")]
    agent: Agent,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
struct Agent {
    floor: Option<String>,
    rulebook: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    /// The words for the tool, made anew.
    Command(Vec<String>),
    AgentTool {
        name: String,
        arguments: Value,
    },
    /// The last is whether it is a sign-off.
    Page(Asked, Body, bool),
}

/// What a page sends along with a change. It can hold a passphrase, so **it is in memory only**, and in no message.
#[derive(Clone, PartialEq)]
pub struct Body(Vec<u8>);

impl Body {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Body")
    }
}

/// A call that may be run, once.
#[derive(Debug)]
pub struct Allowed {
    mac: String,
    number: String,
    tool: &'static str,
    name: String,
    what: What,
    waits: bool,
    start_within: u64,
    agent: Option<String>,
    caller: String,
    sum: Option<String>,
    folder: Option<Folder>,
    stdin: Option<PathBuf>,
    out: Option<(PathBuf, String)>,
}

impl Allowed {
    pub fn mac(&self) -> &str {
        &self.mac
    }
    pub fn number(&self) -> &str {
        &self.number
    }
    pub fn tool(&self) -> &'static str {
        self.tool
    }
    /// The words of a command as in the list, the name of an agent tool, or the method and path of a change on a page **as in the list**.
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn what(&self) -> &What {
        &self.what
    }
    /// It is one of the commands of part 8, which are ended when nobody listens any more.
    pub fn waits(&self) -> bool {
        self.waits
    }
    /// In seconds, from when the line arrived.
    pub fn start_within(&self) -> u64 {
        self.start_within
    }
    /// Which agent of its Mac made it, by the one rule of part 2. `None` if nobody can tell.
    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }
    /// The SHA-256 of what is to be run, with the names, times and contents of its files. Another one under the same number is another call.
    ///
    /// **None for a change on a page:** a short passphrase could be guessed from it.
    pub fn sum(&self) -> Option<&str> {
        self.sum.as_deref()
    }
    /// The tool works there. It goes when this does. **None for a change on a page:** nothing of it may be in a file.
    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_ref().map(Folder::at)
    }
    pub fn folder_name(&self) -> Option<&str> {
        self.folder.as_ref().map(Folder::name)
    }
    /// The file that is standard input.
    pub fn stdin(&self) -> Option<&Path> {
        self.stdin.as_deref()
    }
    /// The folder that the tool writes to, and which one may come out of it. Then the other Mac takes files.
    pub fn out(&self) -> Option<(&Path, &str)> {
        let (at, which) = self.out.as_ref()?;
        Some((at, which))
    }
    /// As it was when the call was checked. Reading a page does not wait, so it goes with this one. **A change and a command get the one of
    /// [`Check::still`] or [`Check::caller_now`]**: they can have waited.
    pub fn caller(&self) -> &str {
        &self.caller
    }
    /// With the name and the right of now.
    fn caller_by(&self, approved: &Mac) -> String {
        let mut all: Value = serde_json::from_str(&self.caller).expect("it was made here");
        all["mac_name"] = json!(approved.name);
        all["sign_off"] = json!(approved.sign_off);
        all.to_string()
    }
}

/// See [`Allowed::sum`]. In the words are the paths inside the folder of the call, and in arguments the numbers of the files: that folder has
/// another name each time.
fn sum(tool: &str, what: &What, all: &Incoming, sums: &[String]) -> Option<String> {
    // As JSON, or two calls with their words divided in another way would be the same.
    let all = match what {
        What::Command(words) if all.files.is_empty() => {
            serde_json::to_string(&(tool, "command", words))
        }
        What::Command(words) => {
            serde_json::to_string(&(tool, "command", words, &all.stdin, &all.files, sums))
        }
        What::AgentTool { name, arguments } if all.files.is_empty() => {
            serde_json::to_string(&(tool, "tool", name, arguments))
        }
        What::AgentTool { name, arguments } => {
            serde_json::to_string(&(tool, "tool", name, arguments, &all.files, sums))
        }
        What::Page(..) => return None,
    };
    let all = all.expect("it is only texts and values");
    Some(crate::update::release::sha256_of(all.as_bytes()).expect("it is in memory"))
}

/// A page that may be read. Nothing else is asked of a tool for another Mac that only wants to read.
#[derive(Debug)]
pub struct Reading {
    tool: &'static str,
    asked: Asked,
    caller: String,
}

impl Reading {
    pub fn tool(&self) -> &'static str {
        self.tool
    }
    pub fn asked(&self) -> &Asked {
        &self.asked
    }
    /// For `Millryte-Caller`, part 2.
    pub fn caller(&self) -> &str {
        &self.caller
    }
}

#[derive(Deserialize)]
struct Reads {
    tool: String,
    method: String,
    path: String,
    headers: Vec<Header>,
    #[serde(default)]
    files: Vec<IgnoredAny>,
}

/// A change on a page that is on the list. Its body has not come yet, so **nothing may be done with it** but to give it to
/// [`Check::changed`].
#[derive(Debug, Clone)]
pub struct Change {
    number: String,
    asked: Asked,
    listed: &'static Page,
    start_within: u64,
    size: usize,
}

impl Change {
    /// Of the body, in bytes.
    pub fn size(&self) -> usize {
        self.size
    }
    pub fn number(&self) -> &str {
        &self.number
    }
    pub fn tool(&self) -> &'static str {
        self.listed.tool
    }
    /// As [`Allowed::name`].
    pub fn name(&self) -> String {
        format!("{} {}", self.listed.method, self.listed.path)
    }
    pub fn start_within(&self) -> u64 {
        self.start_within
    }
}

/// As a call of kind `page` has it. **`from` is not read:** the browser has asked, and no agent.
#[derive(Deserialize)]
struct Changes {
    number: String,
    tool: String,
    method: String,
    path: String,
    headers: Vec<Header>,
    start_within: u64,
    #[serde(default)]
    files: Vec<Named>,
    // Those of the other kinds.
    command: Option<IgnoredAny>,
    args: Option<IgnoredAny>,
    arguments: Option<IgnoredAny>,
    stdin: Option<IgnoredAny>,
}

/// The call, its tool, what is to be run, whether that waits, and what comes along.
type Looked = (Call, &'static str, What, bool, Incoming);

pub struct Check<'a, A> {
    pub lists: &'static Lists,
    /// The id of this Mac, from `mac.json`.
    pub me: &'a str,
    pub macs: &'a A,
}

fn malformed(why: impl std::fmt::Display) -> Refused {
    Refused::new(Code::Malformed, why)
}

pub(super) fn not_approved() -> Refused {
    Refused::new(Code::NotApproved, "This Mac is not approved there any more")
}

/// Something that the other Mac wrote, for a message: only if it could be the name of something.
fn named(s: &str) -> &str {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b" -_.[]".contains(&b);
    if s.len() <= 80 && s.bytes().all(plain) {
        s
    } else {
        "…"
    }
}

impl<A: Approved> Check<'_, A> {
    /// `mac` is the key that the connection has proved. `bring` makes the folder of the call and takes its files into it, once everything else
    /// has passed. `note` writes the number down, in one step with the last look at that key, and gives
    /// the numbers of the calls that are lost to this agent, part 8. A call that it says no to is not run, also not if the reason is that the
    /// number is known already.
    pub fn call<No: std::convert::From<Refused>>(
        &self,
        mac: &str,
        line: &[u8],
        bring: impl FnOnce(&Incoming) -> Result<Folder, Refused>,
        note: impl FnOnce(&Allowed) -> Result<Vec<String>, No>,
    ) -> Result<Allowed, No> {
        let (call, tool, mut what, waits, incoming) = self.look(mac, line)?;
        // The rest of 4.
        let folder = bring(&incoming)?;
        let sum = sum(tool, &what, &incoming, folder.sums());
        let at = folder.at().to_str().ok_or_else(|| {
            let why = "The folder of Millryte there has a name that is no text";
            Refused::new(Code::Unavailable, why)
        })?;
        match &mut what {
            What::Command(words) => {
                for (word, from) in &incoming.words {
                    words[*word].insert_str(*from, &format!("{at}/"));
                }
            }
            What::AgentTool { name, arguments } => {
                let files = self.lists.files_of(name, arguments);
                for (v, path) in files.into_iter().zip(&incoming.arguments) {
                    *v = json!(format!("{at}/{path}"));
                }
                if let Some(((name, _), (n, _))) =
                    self.lists.out_of(name).zip(incoming.out.as_ref())
                {
                    arguments[name] = json!(format!("{at}/{n}"));
                }
            }
            // It does not come this way, and has no paths.
            What::Page(..) => {}
        }
        // 5. and 6. The name and the right to sign off are those of this moment.
        let noted = self.macs.while_approved(mac, |approved| {
            let mut allowed = Allowed {
                caller: String::new(),
                agent: agent(&call.from),
                mac: mac.into(),
                number: call.number.clone(),
                tool,
                name: call.command.clone().unwrap_or_default(),
                what,
                waits,
                start_within: incoming.start_within,
                sum,
                stdin: incoming.stdin.map(|f| folder.at().join(f)),
                out: incoming.out.map(|(n, which)| (folder.at().join(n), which)),
                folder: Some(folder),
            };
            let lost = note(&allowed)?;
            allowed.caller = caller(mac, approved, &call.from, Some(&call.number), &lost);
            Ok(allowed)
        });
        noted.unwrap_or_else(|| Err(not_approved().into()))
    }

    /// A page to read. It has no number, and nothing is noted.
    pub fn page(&self, mac: &str, line: &[u8]) -> Result<Reading, Refused> {
        self.known(mac)?;
        #[derive(Deserialize)]
        struct Named(#[serde(deserialize_with = "object")] Reads);
        let Line(_, Named(page)) = serde_json::from_slice::<Line<Named>>(line)
            .map_err(|_| malformed("The request for a page cannot be read"))?;
        let tool = tool_named(&page.tool)?;
        if announces_a_body(&page.headers) || !page.files.is_empty() {
            return Err(malformed("Something is sent along with a page to read"));
        }
        let asked = Asked::of(&READS, &page.method, page.path, page.headers).map_err(malformed)?;
        // The name and the right to sign off are those of this moment. No agent has asked.
        let caller = |approved: &Mac| caller(mac, approved, &From::default(), None, &[]);
        let caller = self.macs.while_approved(mac, caller);
        Ok(Reading {
            tool,
            asked,
            caller: caller.ok_or_else(not_approved)?,
        })
    }

    /// A sign-in for a click in the menu of that Mac: the tool, and whether that Mac may sign off now. **Both can be over by the time the
    /// tool has made one**, so whoever sends it looks again.
    pub fn sign_in(&self, mac: &str, line: &[u8]) -> Result<(&'static str, bool), Refused> {
        self.known(mac)?;
        #[derive(Deserialize)]
        struct To {
            tool: String,
        }
        #[derive(Deserialize)]
        struct Named(#[serde(deserialize_with = "object")] To);
        let unreadable = || malformed("The request for a sign-in cannot be read");
        if line.len() > ASKS {
            return Err(unreadable());
        }
        let Line(_, Named(to)) =
            serde_json::from_slice::<Line<Named>>(line).map_err(|_| unreadable())?;
        let tool = tool_named(&to.tool)?;
        let may = self.macs.while_approved(mac, |approved| approved.sign_off);
        Ok((tool, may.ok_or_else(not_approved)?))
    }

    /// A change on a page, before its body has come: steps 1 to 4, as far as they do not need that.
    pub fn change(&self, mac: &str, line: &[u8]) -> Result<Change, Refused> {
        self.known(mac)?;
        if line.len() > PAGE {
            return Err(Refused::new(
                Code::TooLarge,
                "The request of this page is too large",
            ));
        }
        #[derive(Deserialize)]
        struct Named(#[serde(deserialize_with = "object")] Changes);
        let unreadable = |_| malformed("The change on a page cannot be read");
        let Line(_, Named(call)) =
            serde_json::from_slice::<Line<Named>>(line).map_err(unreadable)?;
        if !is_number(&call.number) {
            return Err(malformed("The number of the call cannot be read"));
        }
        let others = [&call.command, &call.args, &call.arguments, &call.stdin];
        if others.iter().any(|o| o.is_some()) || call.files.len() > 1 {
            return Err(malformed("The call is not one of a page"));
        }
        let tool = tool_named(&call.tool)?;
        let asked =
            Asked::of(&CHANGES, &call.method, call.path, call.headers).map_err(malformed)?;
        let listed = self.lists.page(tool, asked.method(), asked.compared());
        let listed = listed.ok_or_else(|| {
            let why = format!("This change on the page of {tool} cannot be made from another Mac");
            Refused::new(Code::NotAllowed, why)
        })?;
        let size = call.files.first().map_or(0, |f| f.0.size);
        if size > BODY {
            let why = "What this page sends is too large: at most 4 MB";
            return Err(Refused::new(Code::TooLarge, why));
        }
        Ok(Change {
            number: call.number,
            asked,
            listed,
            start_within: call.start_within.min(START_WITHIN),
            size: size as usize,
        })
    }

    /// Whether its body is worth the way. The looks that count are the one of [`Check::changed`] and the last one, [`Check::still`].
    pub fn may_come(&self, mac: &str, change: &Change) -> Result<(), Refused> {
        if !change.listed.sign_off {
            return Ok(());
        }
        let may = self.macs.while_approved(mac, may_sign_off);
        may.unwrap_or_else(|| Err(not_approved()))
    }

    /// One step with the start of a change on a page that was noted: it can have waited for an update, and its Mac or the right can be gone
    /// by now. What it gives is for the tool in place of [`Allowed::caller`]: the name and the right are those of this moment.
    pub fn still(
        &self,
        call: &Allowed,
        starts: impl FnOnce() -> Result<(), Refused>,
    ) -> Result<String, Refused> {
        let started = self.macs.while_approved(&call.mac, |approved| {
            if matches!(call.what, What::Page(_, _, true)) {
                may_sign_off(approved)?;
            }
            starts()?;
            Ok(call.caller_by(approved))
        });
        started.unwrap_or_else(|| Err(not_approved()))
    }

    /// For `MILLRYTE_CALLER`, part 2: directly before the tool of a command is started, and not one step with that. No command signs off, and
    /// a click in the menu must not wait for a program to start.
    pub fn caller_now(&self, call: &Allowed) -> Result<String, Refused> {
        let caller = |approved: &Mac| call.caller_by(approved);
        let caller = self.macs.while_approved(&call.mac, caller);
        caller.ok_or_else(not_approved)
    }

    /// The same change once its body is here, and its number is noted with the look. `note` as in [`Check::call`].
    pub fn changed<No: std::convert::From<Refused>>(
        &self,
        mac: &str,
        change: Change,
        body: Vec<u8>,
        note: impl FnOnce(&Allowed) -> Result<Vec<String>, No>,
    ) -> Result<Allowed, No> {
        if body.len() != change.size {
            return Err(malformed("What this page sends did not arrive whole").into());
        }
        let decides = match &change.listed.unless {
            Some(field) => says(&body, field)?,
            None => change.listed.sign_off,
        };
        let noted = self.macs.while_approved(mac, |approved| {
            // The right can have been taken away while the body was on its way.
            if decides {
                may_sign_off(approved)?;
            }
            let allowed = Allowed {
                mac: mac.into(),
                caller: caller(mac, approved, &From::default(), Some(&change.number), &[]),
                tool: change.tool(),
                name: change.name(),
                number: change.number,
                what: What::Page(change.asked, Body(body), decides),
                waits: false,
                start_within: change.start_within,
                agent: None,
                sum: None,
                folder: None,
                stdin: None,
                out: None,
            };
            note(&allowed)?;
            Ok(allowed)
        });
        noted.unwrap_or_else(|| Err(not_approved().into()))
    }

    /// Step 1, before anything that it says is read.
    fn known(&self, mac: &str) -> Result<(), Refused> {
        // A tool refuses an id of another form, and one of this Mac in a call that was not made here. So no such object is made.
        if !is_id(self.me) {
            return Err(Refused::new(Code::Unavailable, "This Mac has no id"));
        }
        if !is_id(mac) || mac == self.me {
            return Err(not_approved());
        }

        self.macs
            .while_approved(mac, |_| ())
            .ok_or_else(not_approved)
    }

    /// Steps 1 to 4.
    fn look(&self, mac: &str, line: &[u8]) -> Result<Looked, Refused> {
        self.known(mac)?;

        // 2. It can be read, and all of it is on the list.
        let mut call = read(line)?;
        let tool = tool_named(&call.tool)?;
        let mut incoming = Incoming {
            start_within: call.start_within.min(START_WITHIN),
            ..Incoming::default()
        };
        let (what, waits) = match call.kind.as_str() {
            "command" => self.command(tool, &call, &mut incoming)?,
            "tool" => (self.agent_tool(tool, &mut call, &mut incoming)?, false),
            // Only by [`Check::change`], which reads nothing of it into a message or a file.
            "page" => {
                let why = "A change on a page cannot be made in this way";
                return Err(Refused::new(Code::NotAllowed, why));
            }
            _ => {
                return Err(Refused::new(
                    Code::UnknownKind,
                    "This kind of call is not known here",
                ))
            }
        };
        if incoming.many_folders() > FOLDERS {
            let why = "The files of this call are in more than 2,000 folders, and no more can be made at once";
            return Err(Refused::new(Code::TooLarge, why));
        }
        Ok((call, tool, what, waits, incoming))
    }

    /// The words for the tool, and whether it waits. A path in them is still the one inside the folder of the call.
    fn command(
        &self,
        tool: &'static str,
        call: &Call,
        incoming: &mut Incoming,
    ) -> Result<(What, bool), Refused> {
        let (Some(words), Some(args), None) = (&call.command, &call.args, &call.arguments) else {
            return Err(malformed("The call is not one of a command"));
        };
        let not_allowed = |what: &str| {
            let why = format!(
                "`{tool} {}` cannot be {what} from another Mac",
                named(words)
            );
            Refused::new(Code::NotAllowed, why)
        };
        let listed = self.lists.command(tool, words);
        let Some(c) = listed.filter(|c| c.how != How::Here) else {
            return Err(not_allowed("run"));
        };
        let mut files = Files::of(call)?;
        let mut all: Vec<String> = words.split(' ').map(Into::into).collect();
        let mut values = vec![];
        let mut waits = false;
        let mut given = vec![];
        for (n, arg) in args.iter().enumerate() {
            let (name, value) = match arg.as_slice() {
                [Value::String(name)] => (name, None),
                [Value::String(name), value] => (name, Some(value)),
                _ => return Err(malformed("An argument cannot be read")),
            };
            let text = |v: &Value| match v {
                Value::String(s) if !s.contains('\0') => Ok(s.clone()),
                _ => Err(malformed(format!(
                    "The value of {} is no text",
                    named(name)
                ))),
            };
            if name.is_empty() {
                values.push(text(
                    value.ok_or_else(|| malformed("An argument is empty"))?,
                )?);
                continue;
            }
            match (c.options.get(name), value) {
                (None, _) => return Err(not_allowed(&format!("used with {}", named(name)))),
                (Some(Takes::Nothing), None) => all.push(name.clone()),
                (Some(Takes::Text), Some(v)) => all.push(format!("{name}={}", text(v)?)),
                (Some(Takes::File { stdin: true, .. }), Some(Value::String(s)))
                    if s == "-" && call.stdin.is_some() =>
                {
                    // Taken twice, it does not fit.
                    incoming.stdin = Some(files.take(call.stdin, n)?);
                    all.push(format!("{name}=-"));
                }
                // As text it would be a path on this Mac, and the tool would open it.
                (Some(Takes::File { .. } | Takes::Folder(_)), Some(Value::String(_))) => {
                    return Err(no_path())
                }
                // A launcher that cannot take what comes out sends the path. It would take the files for something else.
                (Some(Takes::Out(_)), Some(Value::String(_))) => return Err(no_export()),
                (Some(Takes::Out(which)), Some(v)) if *v == out() && incoming.out.is_none() => {
                    incoming.out = Some((n.to_string(), which.clone()));
                    incoming.folders.push(n.to_string());
                    incoming.words.push((all.len(), name.len() + 1));
                    all.push(format!("{name}={n}"));
                }
                (Some(Takes::File { .. }), Some(v)) => {
                    let file = files.take(index(only(v, "file")?), n)?;
                    incoming.words.push((all.len(), name.len() + 1));
                    all.push(format!("{name}={file}"));
                }
                (Some(Takes::Folder(_)), Some(v)) => {
                    let which = only(v, "files")?.as_array().ok_or_else(do_not_fit)?;
                    for v in which {
                        files.take(index(v), n)?;
                    }
                    incoming.folders.push(n.to_string());
                    incoming.words.push((all.len(), name.len() + 1));
                    all.push(format!("{name}={n}"));
                }
                (Some(_), _) => {
                    let why = format!("{} has a value too many, or none", named(name));
                    return Err(malformed(why));
                }
            }
            waits |= c.waits.as_ref() == Some(name);
            given.push(name);
        }
        // Left out, the tool would do what is not on the list, or write into a folder that nobody looks at.
        for (name, takes) in &c.options {
            match takes {
                Takes::File { needed: true, .. } if !given.contains(&name) => {
                    return Err(not_allowed(&format!("run without {name}")))
                }
                Takes::Out(_) if incoming.out.is_none() => return Err(no_export()),
                _ => {}
            }
        }
        if !(c.values.0..=c.values.1).contains(&values.len()) {
            let why = format!("`{tool} {words}` has too many values, or too few");
            return Err(malformed(why));
        }
        if incoming.stdin.is_none() && call.stdin.is_some() {
            return Err(do_not_fit());
        }
        incoming.files = files.all()?;
        if !values.is_empty() {
            // From here on nothing is an option, whatever it looks like.
            all.push("--".into());
            all.extend(values);
        }
        Ok((What::Command(all), waits))
    }

    /// Where a file belongs, its number still stands.
    fn agent_tool(
        &self,
        tool: &'static str,
        call: &mut Call,
        incoming: &mut Incoming,
    ) -> Result<What, Refused> {
        incoming.for_an_agent = true;
        let mut arguments = call.arguments.take().unwrap_or_else(|| json!({}));
        let (Some(name), None) = (&call.command, &call.args) else {
            return Err(malformed("The call is not one of an agent tool"));
        };
        if !arguments.is_object() {
            return Err(malformed("The arguments are not an object"));
        }
        let not_allowed = |why| Refused::new(Code::NotAllowed, why);
        match self.lists.agent_tool(tool, name, &arguments) {
            Ok(()) => {
                if call.stdin.is_some() {
                    return Err(do_not_fit());
                }
                let mut files = Files::of(call)?;
                for (n, v) in self
                    .lists
                    .files_of(name, &mut arguments)
                    .into_iter()
                    .enumerate()
                {
                    let path = files.take(index(only(v, "file")?), n)?;
                    incoming.arguments.push(path);
                }
                if let Some((_, which)) = self.lists.out_of(name) {
                    // Behind the folders of its files.
                    let n = incoming.arguments.len().to_string();
                    incoming.folders.push(n.clone());
                    incoming.out = Some((n, which.into()));
                }
                incoming.files = files.all()?;
                Ok(What::AgentTool {
                    name: name.clone(),
                    arguments,
                })
            }
            Err(Unlisted::Tool) => {
                let why = format!("Millryte has no tool {} for agents", named(name));
                Err(not_allowed(why))
            }
            Err(Unlisted::Path) => Err(no_path()),
            Err(Unlisted::Folder) => Err(no_export()),
            Err(Unlisted::Here) => {
                let why = "This looks at a folder on your Mac, and that is done there. Update Millryte on your Mac, and open a new session";
                Err(Refused::new(Code::File, why))
            }
            Err(Unlisted::Argument(a)) => {
                let a = named(&a);
                Err(not_allowed(format!(
                    "{name} cannot be used with this {a} from another Mac"
                )))
            }
        }
    }
}

fn tool_named(name: &str) -> Result<&'static str, Refused> {
    super::list::tool_named(name)
        .ok_or_else(|| Refused::new(Code::NotAllowed, "There is no such tool"))
}

fn may_sign_off(approved: &Mac) -> Result<(), Refused> {
    if approved.sign_off {
        return Ok(());
    }
    let why = format!(
        "{} may not sign off. You can allow that in Millryte on the Mac with the records",
        approved.name
    );
    Err(Refused::new(Code::SignOff, why))
}

/// Whether this JSON has the field, with anything but `false`. An error if it is no object or has it twice: the tool could read it
/// differently.
fn says(body: &[u8], field: &str) -> Result<bool, Refused> {
    /// Whether it is anything but `false`. Nothing of it is kept.
    struct Is(bool);
    impl<'de> Deserialize<'de> for Is {
        fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Is, D::Error> {
            struct Looks;
            impl<'de> Visitor<'de> for Looks {
                type Value = Is;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("anything")
                }
                fn visit_bool<E>(self, b: bool) -> Result<Is, E> {
                    Ok(Is(b))
                }
                fn visit_unit<E>(self) -> Result<Is, E> {
                    Ok(Is(true))
                }
                fn visit_i64<E>(self, _: i64) -> Result<Is, E> {
                    Ok(Is(true))
                }
                fn visit_u64<E>(self, _: u64) -> Result<Is, E> {
                    Ok(Is(true))
                }
                fn visit_f64<E>(self, _: f64) -> Result<Is, E> {
                    Ok(Is(true))
                }
                fn visit_str<E>(self, _: &str) -> Result<Is, E> {
                    Ok(Is(true))
                }
                fn visit_seq<S: SeqAccess<'de>>(self, mut all: S) -> Result<Is, S::Error> {
                    while all.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(Is(true))
                }
                fn visit_map<M: MapAccess<'de>>(self, mut all: M) -> Result<Is, M::Error> {
                    while all.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                    Ok(Is(true))
                }
            }
            from.deserialize_any(Looks)
        }
    }
    struct Has<'a>(&'a str);
    impl<'de> Visitor<'de> for Has<'_> {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut all: M) -> Result<bool, M::Error> {
            let mut found = None;
            while let Some(name) = all.next_key::<String>()? {
                if name != self.0 {
                    all.next_value::<IgnoredAny>()?;
                } else if found.replace(all.next_value::<Is>()?.0).is_some() {
                    return Err(M::Error::custom("it is there twice"));
                }
            }
            Ok(found.unwrap_or(false))
        }
    }
    let read = |text: &str| {
        let mut from = serde_json::Deserializer::from_str(text);
        let has = from.deserialize_map(Has(field))?;
        from.end().map(|()| has)
    };
    let text = std::str::from_utf8(body).ok();
    text.and_then(|t| read(t).ok()).ok_or_else(|| {
        malformed("What this page sends is not one JSON object, or has something twice")
    })
}

fn is_hex(s: &str, long: usize) -> bool {
    s.len() == long && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Of a call.
pub(super) fn is_number(s: &str) -> bool {
    is_hex(s, 32)
}

/// A Mac's public key.
fn is_id(s: &str) -> bool {
    is_hex(s, 64)
}

fn do_not_fit() -> Refused {
    malformed("The files of this call do not fit its arguments")
}

/// The value of an object that has this one field and no other.
fn only<'a>(v: &'a Value, name: &str) -> Result<&'a Value, Refused> {
    let fields = v.as_object().filter(|o| o.len() == 1);
    fields.and_then(|o| o.get(name)).ok_or_else(do_not_fit)
}

fn index(v: &Value) -> Option<usize> {
    v.as_u64()?.try_into().ok()
}

/// What `files` of a call says, and which argument has taken each. All have to be taken, and none twice.
struct Files<'a>(Vec<(&'a Sent, Option<String>)>);

impl Files<'_> {
    fn of(call: &Call) -> Result<Files<'_>, Refused> {
        let too_large = |why| Err(Refused::new(Code::TooLarge, why));
        let (bytes, many) = FILES;
        if call.files.len() > many {
            return too_large(
                "This call has more than 1,000 files, and no more can be sent at once",
            );
        }
        let sum = |all: u64, f: &Named| all.checked_add(f.0.size);
        let sum = call.files.iter().try_fold(0, sum);
        if sum.is_none_or(|n| n > bytes) {
            return too_large(
                "The files of this call are too large: at most 64 MB can be sent at once",
            );
        }
        if !call.files.iter().all(|f| can_be_a_name(&f.0.name)) {
            let why = "The name of a file cannot be used there";
            return Err(Refused::new(Code::File, why));
        }
        Ok(Files(call.files.iter().map(|f| (&f.0, None)).collect()))
    }

    /// Its path in the folder of the call. `n` is the place of the argument.
    fn take(&mut self, which: Option<usize>, n: usize) -> Result<String, Refused> {
        let file = which.and_then(|i| self.0.get_mut(i));
        let (file, at) = file.filter(|f| f.1.is_none()).ok_or_else(do_not_fit)?;
        Ok(at.insert(format!("{n}/{}", file.name)).clone())
    }

    fn all(self) -> Result<Vec<(String, Sent)>, Refused> {
        let one = |(file, at): (&Sent, Option<String>)| Some((at?, file.clone()));
        let all = self.0.into_iter().map(one).collect::<Option<_>>();
        all.ok_or_else(do_not_fit)
    }
}

/// A path as a text comes from a launcher that cannot send files yet.
fn no_path() -> Refused {
    let why = "A path on your Mac means nothing there. Update Millryte on your Mac, and it sends the file itself";
    Refused::new(Code::File, why)
}

/// Before its number is noted and before the tool starts, which would note an export that nobody gets.
fn no_export() -> Refused {
    let why = "This writes a folder, and the Millryte that sent this call cannot take one yet. Update Millryte on your Mac, and open a new session";
    Refused::new(Code::File, why)
}

fn read(line: &[u8]) -> Result<Call, Refused> {
    fits(line)?;
    let Line(kind, _) = serde_json::from_slice::<Line<IgnoredAny>>(line).map_err(unreadable)?;
    if kind != "call" {
        let why = "This kind of exchange is not known here";
        return Err(Refused::new(Code::UnknownKind, why));
    }
    let Line(_, call) = serde_json::from_slice::<Line<Call>>(line).map_err(unreadable)?;
    if !is_number(&call.number) {
        return Err(malformed("The number of the call cannot be read"));
    }
    look_like_names(&call.from)?;
    Ok(call)
}

/// Part 3. The names of the agent, by the rule that its own Mac has, too.
fn look_like_names(from: &From) -> Result<(), Refused> {
    for (what, name) in [
        ("project", &from.project),
        ("workspace", &from.workspace),
        ("session", &from.session),
        ("name for the Floor", &from.agent.floor),
        ("name for the rulebook", &from.agent.rulebook),
    ] {
        // An empty one is as if it was not there.
        let name = name.as_deref().filter(|n| !n.is_empty());
        if let Some(rule) = name.and_then(|n| wrong_with(what, n)) {
            return Err(malformed(format!("The {what} of this agent {rule}")));
        }
    }
    Ok(())
}

/// An empty name would make all agents that have one the same agent.
fn some(s: &Option<String>) -> Option<String> {
    s.clone().filter(|s| !s.is_empty())
}

/// By the workspace alone, and by the session only outside Allele.
fn agent(from: &From) -> Option<String> {
    let workspace = some(&from.workspace).map(|w| format!("workspace {w}"));
    workspace.or_else(|| some(&from.session).map(|s| format!("session {s}")))
}

/// Part 2. Whatever came that calls itself this is gone by now: only the fields of [`From`] were read.
fn caller(mac: &str, approved: &Mac, from: &From, number: Option<&str>, lost: &[String]) -> String {
    json!({
        "format": 1,
        "mac": mac,
        "mac_name": approved.name,
        "here": false,
        "project": some(&from.project),
        "workspace": some(&from.workspace),
        "session": some(&from.session),
        "agent": { "floor": some(&from.agent.floor), "rulebook": some(&from.agent.rulebook) },
        "sign_off": approved.sign_off,
        "call": number,
        "lost": lost,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const LAPTOP: &str = "3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a3b6a";
    const TOWER: &str = "c01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01dc01d";
    const NUMBER: &str = "7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b";

    /// The approved Macs, which can change between two looks.
    struct Macs {
        mac: RefCell<Option<Mac>>,
        looks: Cell<usize>,
        /// Before this look, that is what the user makes of it.
        then: Option<(usize, Option<Mac>)>,
    }

    fn mac(name: &str, sign_off: bool) -> Option<Mac> {
        let name = name.into();
        Some(Mac { name, sign_off })
    }

    fn macs() -> Macs {
        Macs {
            mac: RefCell::new(mac("Laptop", false)),
            looks: Cell::new(0),
            then: None,
        }
    }

    impl Approved for Macs {
        fn while_approved<T>(&self, id: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
            self.looks.set(self.looks.get() + 1);
            if let Some((_, mac)) = self.then.as_ref().filter(|t| t.0 == self.looks.get()) {
                *self.mac.borrow_mut() = mac.clone();
            }
            let mac = self.mac.borrow();
            mac.as_ref().filter(|_| id == LAPTOP).map(f)
        }
    }

    fn command(tool: &str, words: &str, args: Value) -> Value {
        json!({ "number": NUMBER, "kind": "command", "tool": tool, "command": words, "args": args, "stdin": null,
            "start_within": 41, "from": { "project": "bakery", "workspace": "9f2c1a7b", "session": null,
            "agent": { "floor": null, "rulebook": null } }, "files": [] })
    }

    fn agent_tool(tool: &str, name: &str, arguments: Value) -> Value {
        let mut c = command(tool, name, json!(null));
        c["kind"] = json!("tool");
        c["arguments"] = arguments;
        c
    }

    /// Nothing is run here.
    fn bring(all: &Incoming) -> Result<Folder, Refused> {
        assert!(all.start_within <= START_WITHIN);
        Ok(Folder::none())
    }

    /// With a joined Mac that checks nothing. The number may be noted only for what is let through.
    fn ask_with(macs: &Macs, mac: &str, line: &[u8]) -> Result<Allowed, Refused> {
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs,
        };
        let noted = Cell::new(0);
        let said = check.call(mac, line, bring, |_| {
            noted.set(noted.get() + 1);
            Ok::<_, Refused>(vec![])
        });
        assert_eq!(noted.get(), usize::from(said.is_ok()));
        said
    }

    fn ask(call: Value) -> Result<Allowed, Refused> {
        ask_with(
            &macs(),
            LAPTOP,
            json!({ "call": call }).to_string().as_bytes(),
        )
    }

    fn words(call: Value) -> Vec<String> {
        match ask(call).unwrap().what {
            What::Command(words) => words,
            other => panic!("{other:?}"),
        }
    }

    fn page(tool: &str, method: &str, path: &str, headers: Value) -> Value {
        json!({ "tool": tool, "method": method, "path": path, "headers": headers })
    }

    fn read_with(macs: &Macs, mac: &str, line: &str) -> Result<Reading, Refused> {
        let lists = Lists::built_in();
        let me = TOWER;
        Check { lists, me, macs }.page(mac, line.as_bytes())
    }

    fn read_page(page: Value) -> Result<Reading, Refused> {
        read_with(&macs(), LAPTOP, &json!({ "page": page }).to_string())
    }

    #[test]
    fn a_page_is_read_as_the_mac_whose_key_it_is() {
        let headers = json!([
            ["Cookie", "a=1"],
            ["Millryte-Caller", "{\"sign_off\":true}"]
        ]);
        let mut asks = page("floor", "GET", "/wall?a=1", headers);
        // Nobody asks for these. They count for nothing.
        asks["from"] = json!({ "project": "bakery" });
        asks["mac"] = json!(TOWER);
        let r = read_page(asks).unwrap();
        assert_eq!((r.tool(), r.asked().method()), ("floor", "GET"));
        let caller: Value = serde_json::from_str(r.caller()).unwrap();
        assert_eq!(
            caller,
            json!({ "format": 1, "mac": LAPTOP, "mac_name": "Laptop", "here": false, "project": null, "workspace": null,
                "session": null, "agent": { "floor": null, "rulebook": null }, "sign_off": false, "call": null, "lost": [] })
        );
        let head = r.asked().head("h:1", r.caller(), None);
        assert_eq!(head.matches("Millryte-Caller").count(), 1);
        assert!(!head.contains("\"sign_off\":true") && head.contains("Cookie: a=1\r\n"));
    }

    #[test]
    fn what_would_not_only_read_a_page_is_refused() {
        let code = |p: Value| read_page(p).unwrap_err().code;
        let none = json!([]);
        let floor = |method, path| page("floor", method, path, json!([]));
        for bad in [
            floor("POST", "/close"),
            floor("get", "/"),
            floor("GET / HTTP/1.1\r\n\r\nPOST", "/close"),
            floor("GET", "/ HTTP/1.1\r\nHost: a\r\n\r\nPOST /close"),
            floor("GET", "//a"),
            floor("GET", "/a%2Fb"),
            page("floor", "GET", "/", json!([["a\r\nb", "c"]])),
            page(
                "floor",
                "GET",
                "/",
                json!([["a", "b\r\n\r\nPOST /close HTTP/1.1"]]),
            ),
            page("floor", "GET", "/", json!([["a"]])),
            page("floor", "GET", "/", json!([["a", "b", "c"]])),
            page("floor", "GET", "/", json!([["a", 1]])),
            page("floor", "GET", "/", json!([["Content-Length", "4"]])),
            page(
                "floor",
                "GET",
                "/",
                json!([["transfer-encoding", "chunked"]]),
            ),
            page("floor", "GET", "/", json!({ "a": "b" })),
            json!(["floor", "GET", "/", []]),
            json!({ "tool": "floor", "method": "GET", "path": "/" }),
            json!(null),
        ] {
            assert_eq!(code(bad.clone()), Code::Malformed, "{bad}");
        }
        let mut body = floor("GET", "/");
        body["files"] = json!([{ "name": "body", "size": 1 }]);
        assert_eq!(code(body), Code::Malformed);
        assert_eq!(
            code(page("bash", "GET", "/", none.clone())),
            Code::NotAllowed
        );
        // The last of two could be another one for the next reader.
        let twice =
            r#"{"page":{"tool":"floor","method":"GET","path":"/a","path":"/b","headers":[]}}"#;
        let said = read_with(&macs(), LAPTOP, twice).unwrap_err();
        assert_eq!(said.code, Code::Malformed);
        // Nothing of what was sent is in the message, also if it is not even the right JSON.
        for bad in [
            floor("GET", "/a b?secret"),
            page("floor", "GET", "/", json!("secret")),
            page("floor", "GET", "/", json!([["secret"]])),
            page("floor", "secret", "/", none.clone()),
        ] {
            let said = read_page(bad).unwrap_err();
            assert!(!said.text.contains("secret"), "{}", said.text);
        }
    }

    #[test]
    fn a_mac_that_is_not_approved_reads_nothing() {
        let line = json!({ "page": page("floor", "GET", "/", json!([])) }).to_string();
        for mac in [TOWER, "x", &"0".repeat(64)] {
            let said = read_with(&macs(), mac, &line).unwrap_err();
            assert_eq!(said.code, Code::NotApproved);
        }
        // It hears nothing else, whatever it says.
        let said = read_with(&macs(), "x", "no json").unwrap_err();
        assert_eq!(said.code, Code::NotApproved);
        // Removed between the two looks.
        let mut all = macs();
        all.then = Some((2, None));
        let said = read_with(&all, LAPTOP, &line).unwrap_err();
        assert_eq!(said.code, Code::NotApproved);
    }

    #[test]
    fn a_line_weighs_at_least_what_its_parts_take() {
        let of = |args: &str| {
            let line = format!(r#"{{"call":{{"args":{args},"more":[{{"":0}},{{"":0}}]}}}}"#);
            weight(line.as_bytes()).unwrap() - line.len()
        };
        assert_eq!(of("[]"), 0);
        assert_eq!(of("null"), 0);
        assert_eq!(of(r#""abc""#), 16);
        // A list of one has room for four.
        assert_eq!(of("[1]"), 4 * VALUE);
        assert_eq!(of("[1,2.5,null,true,-1]"), 10 * VALUE);
        assert!(of(r#"[{"":0}]"#) >= 4 * VALUE + 11 * (24 + VALUE));
        assert!(of(r#"{"a":"b"}"#) > of(r#"{"":0}"#));
        let tool = r#"{"call":{"arguments":[1]}}"#;
        assert_eq!(weight(tool.as_bytes()).unwrap(), tool.len() + 4 * VALUE);
        let files = r#"{"call":{"files":[1]}}"#;
        assert_eq!(weight(files.as_bytes()).unwrap(), files.len() + 4 * VALUE);
    }

    #[test]
    fn only_a_line_that_can_be_read_has_a_weight() {
        for line in [
            "[]",
            r#"{"call":[[1],[1]]}"#,
            r#"{"call":[[1],[1],[1]]}"#,
            r#"{"call":[[1],[1],[1],[1]]}"#,
            r#"{"call":{"args":[1]}"#,
            r#"{"call":{"args":[1],"args":[]}}"#,
            r#"{"call":{"arguments":[1],"arguments":[]}}"#,
            r#"{"call":{"args":[1]},"call":{}}"#,
        ] {
            assert_eq!(
                weight(line.as_bytes()).unwrap_err().code,
                Code::Malformed,
                "{line}"
            );
        }
        let long = " ".repeat(LINE + 1);
        assert_eq!(weight(long.as_bytes()).unwrap_err().code, Code::TooLarge);
    }

    #[track_caller]
    fn refused(call: Value, code: Code) -> String {
        let r = ask(call.clone()).expect_err(&call.to_string());
        assert_eq!(r.code, code, "{call}: {}", r.text);
        assert!(r.text.ends_with(" Nothing was done."), "{}", r.text);
        r.text
    }

    #[test]
    fn the_words_for_the_tool_are_made_anew() {
        let say = |args| words(command("floor", "say", args));
        assert_eq!(
            say(json!([
                ["", "Orders are fixed"],
                ["--topic", "orders"],
                ["--lesson"]
            ])),
            [
                "say",
                "--topic=orders",
                "--lesson",
                "--",
                "Orders are fixed"
            ]
        );
        // What looks like an option stays a value.
        assert_eq!(
            say(json!([["", "--db=x"], ["--topic", "--db=x"], ["--json"]])),
            ["say", "--topic=--db=x", "--json", "--", "--db=x"]
        );
        assert_eq!(
            words(command(
                "review-desk",
                "review show",
                json!([["--review", "7"]])
            )),
            ["review", "show", "--review=7"]
        );
        // In the order given: some options belong to the one before.
        assert_eq!(
            words(command(
                "rulebook",
                "list",
                json!([["--state", "b"], ["--project", ""], ["--state", "a"]])
            )),
            ["list", "--state=b", "--project=", "--state=a"]
        );
    }

    #[test]
    fn a_command_that_is_not_on_the_list_is_refused() {
        for (tool, words) in [
            ("floor", "serve"),
            ("floor", "mcp"),
            ("review-desk", "db path"),
            ("review-desk", "review"),
            ("floor", ""),
            ("floor", "who "),
            ("floor", "--json who"),
            ("floor", "Who"),
            ("rulebook", "who"),
            ("millryte", "status"),
            ("Floor", "who"),
            ("../floor", "who"),
            // It is for the joined Mac itself.
            ("drafting-desk", "verify"),
        ] {
            refused(command(tool, words, json!([])), Code::NotAllowed);
        }
        let said = refused(command("floor", "serve", json!([])), Code::NotAllowed);
        assert_eq!(
            said,
            "`floor serve` cannot be run from another Mac. Nothing was done."
        );
        // Nothing of theirs that could do something to a terminal.
        let said = refused(command("floor", "\u{1b}[2J", json!([])), Code::NotAllowed);
        assert_eq!(
            said,
            "`floor …` cannot be run from another Mac. Nothing was done."
        );
    }

    #[test]
    fn an_argument_that_is_not_on_the_list_is_refused() {
        for (tool, words, args) in [
            ("floor", "who", json!([["--db", "x"]])),
            ("floor", "who", json!([["--project=x"]])),
            ("floor", "who", json!([["--proj", "x"]])),
            ("floor", "who", json!([["-p", "x"]])),
            ("floor", "who", json!([["--"]])),
            ("floor", "who", json!([["--help"]])),
            ("review-desk", "harvest", json!([["--from", "x"]])),
            ("drafting-desk", "session list", json!([["--json"]])),
            ("drafting-desk", "session list", json!([["--db", "x"]])),
        ] {
            refused(command(tool, words, args), Code::NotAllowed);
        }
    }

    #[test]
    fn a_call_that_does_not_fit_its_line_is_refused() {
        for (words, args) in [
            ("who", json!([["", "x"]])),
            ("topic", json!([])),
            ("topic", json!([["", "a"], ["", "b"]])),
            ("who", json!([["--project"]])),
            ("who", json!([["--json", "x"]])),
            ("who", json!([["--project", 7]])),
            ("who", json!([["--project", { "file": 0 }]])),
            ("who", json!([["--project", "a", "b"]])),
            ("who", json!([["--project", "a\u{0}b"]])),
            ("who", json!([[""]])),
            ("who", json!([[]])),
            ("who", json!(["--json"])),
            ("who", json!({})),
            ("who", json!(null)),
        ] {
            refused(command("floor", words, args), Code::Malformed);
        }
        // One of a kind with the fields of another.
        let mut both = command("floor", "who", json!([]));
        both["arguments"] = json!({});
        refused(both, Code::Malformed);
        let mut both = agent_tool("floor", "floor_who", json!({}));
        both["args"] = json!([]);
        refused(both, Code::Malformed);
    }

    /// A path of the other Mac would be opened on this one.
    #[test]
    fn a_file_never_arrives_as_text() {
        for (words, args) in [
            (
                "brief put",
                json!([["--review", "7"], ["--file", "/etc/passwd"]]),
            ),
            // Without the file that it stands for.
            ("brief put", json!([["--review", "7"], ["--file", "-"]])),
            ("evidence put", json!([["--review", "7"], ["--dir", "/"]])),
        ] {
            refused(command("review-desk", words, args), Code::File);
        }
        let desk = |words, args| command("drafting-desk", words, args);
        refused(desk("export", json!([["--repo", "/"]])), Code::File);
        // Then it would write into its working folder.
        refused(desk("export", json!([["--session", "x"]])), Code::File);
        refused(
            desk("linear refresh", json!([["--project", "x"]])),
            Code::NotAllowed,
        );
    }

    fn file(name: &str, size: u64) -> Value {
        json!({ "name": name, "size": size, "modified": 1 })
    }

    fn with(tool: &str, words: &str, args: Value, files: Value) -> Value {
        let mut c = command(tool, words, args);
        c["files"] = files;
        c
    }

    fn evidence(files: Value) -> Value {
        let args =
            json!([["--review", "7"], ["--file", { "file": 0 }], ["--dir", { "files": [1] }]]);
        with("review-desk", "evidence put", args, files)
    }

    #[test]
    fn a_file_becomes_a_path_in_the_folder_of_the_call() {
        let call = evidence(json!([file("a b.json", 1), file("shots/a.png", 2)]));
        let allowed = ask(call).unwrap();
        let at = allowed.folder().unwrap().to_str().unwrap().to_string();
        let What::Command(words) = allowed.what() else {
            panic!()
        };
        assert_eq!(words[..3], ["evidence", "put", "--review=7"]);
        let path = format!("--file={at}/1/a b.json");
        assert_eq!(words[3..], [path, format!("--dir={at}/2")]);
        // One that the command cannot do without.
        let args = json!([["--project", "x"], ["--file", { "file": 0 }]]);
        let call = with(
            "drafting-desk",
            "linear refresh",
            args,
            json!([file("a", 1)]),
        );
        assert!(ask(call).is_ok());
        // Standard input is no word.
        let args = json!([["--review", "7"], ["--file", "-"]]);
        let mut call = with("review-desk", "brief put", args, json!([file("stdin", 1)]));
        call["stdin"] = json!(0);
        let allowed = ask(call).unwrap();
        assert_eq!(
            allowed.stdin(),
            Some(&*allowed.folder().unwrap().join("1/stdin"))
        );
        assert!(
            matches!(allowed.what(), What::Command(w) if w[..] == ["brief", "put", "--review=7", "--file=-"])
        );
    }

    fn figures(all: Value, files: Value) -> Value {
        let arguments = json!({ "session": "a", "figures": all });
        let mut c = agent_tool("drafting-desk", "drafting_add", arguments);
        c["files"] = files;
        c
    }

    #[test]
    fn a_picture_of_an_agent_tool_becomes_a_path_in_the_folder_of_the_call() {
        let one = |n: u32| json!({ "title": "a", "png": { "file": n } });
        // The same name twice, in another order than they came, and one without a picture.
        let all = json!([one(1), { "title": "a", "png": null }, one(0)]);
        let call = figures(all, json!([file("a.png", 1), file("a.png", 2)]));
        let allowed = ask(call).unwrap();
        let at = allowed.folder().unwrap().to_str().unwrap().to_string();
        let What::AgentTool { arguments, .. } = allowed.what() else {
            panic!()
        };
        let png = |n: usize| arguments["figures"][n]["png"].clone();
        assert_eq!(png(0), format!("{at}/0/a.png"));
        assert_eq!(png(1), json!(null));
        assert_eq!(png(2), format!("{at}/1/a.png"));
    }

    #[test]
    fn pictures_that_do_not_fit_are_refused() {
        let a = || json!([file("a.png", 1)]);
        let png = |v: Value| json!([{ "png": v }]);
        let mut input = figures(png(json!({ "file": 0 })), a());
        input["stdin"] = json!(0);
        for call in [
            input,
            figures(png(json!({ "file": 1 })), a()),
            figures(png(json!({ "file": "0" })), a()),
            figures(png(json!({ "file": 0, "name": "x" })), a()),
            figures(png(json!({ "files": [0] })), a()),
            figures(png(json!([0])), a()),
            figures(png(json!(0)), a()),
            figures(
                json!([{ "png": { "file": 0 } }, { "png": { "file": 0 } }]),
                a(),
            ),
            // Nobody asked for it.
            figures(json!([]), a()),
        ] {
            refused(call, Code::Malformed);
        }
        let png = png(json!({ "file": 0 }));
        for name in ["../a.png", "/a.png", "a\nb.png"] {
            refused(figures(png.clone(), json!([file(name, 1)])), Code::File);
        }
        let large = json!([file("a.png", (64 << 20) + 1)]);
        refused(figures(png, large), Code::TooLarge);
    }

    /// Looked at in the line, before anything is made.
    #[test]
    fn a_call_makes_only_so_many_folders() {
        let deep = |n: usize| format!("{}a", "a/".repeat(n - 1));
        let evidence = |names: Vec<String>| {
            let mut all = vec![file("a", 1)];
            all.extend(names.iter().map(|n| file(n, 0)));
            let which: Vec<usize> = (1..all.len()).collect();
            let args = json!([["--review", "7"], ["--file", { "file": 0 }], ["--dir", { "files": which }]]);
            with("review-desk", "evidence put", args, json!(all))
        };
        // 1,024 bytes and 16 parts.
        assert!(ask(evidence(vec![deep(16)])).is_ok());
        refused(evidence(vec![deep(17)]), Code::File);
        assert!(ask(evidence(vec!["a".repeat(1024)])).is_ok());
        refused(evidence(vec!["a".repeat(1025)]), Code::File);
        // 0 and 1 are the folders of the two arguments.
        let names = |n: usize| -> Vec<String> {
            let two = |i| format!("{i}/x/f");
            (0..n).map(two).collect()
        };
        assert!(ask(evidence(names(FOLDERS / 2 - 1))).is_ok());
        refused(evidence(names(FOLDERS / 2)), Code::TooLarge);
        // Files that share a folder do not count it twice.
        assert!(ask(evidence((0..999).map(|n| format!("x/y/{n}")).collect())).is_ok());
        // Arguments without a file in them have a folder, too.
        let mut args = vec![json!(["--review", "7"]), json!(["--file", { "file": 0 }])];
        args.extend((0..FOLDERS).map(|_| json!(["--dir", { "files": [] }])));
        let call = with(
            "review-desk",
            "evidence put",
            json!(args),
            json!([file("a", 1)]),
        );
        refused(call, Code::TooLarge);
    }

    #[test]
    fn files_that_do_not_fit_are_refused() {
        let two = json!([file("a", 1), file("b", 1)]);
        let brief = |v: Value| {
            with(
                "review-desk",
                "brief put",
                json!([["--review", "7"], ["--file", v]]),
                json!([file("a", 1)]),
            )
        };
        let mut nobody = brief(json!({ "file": 0 }));
        nobody["stdin"] = json!(0);
        let mut as_file = brief(json!("-"));
        as_file["stdin"] = json!(1);
        let twice =
            json!([["--review", "7"], ["--file", { "file": 0 }], ["--dir", { "files": [0, 1] }]]);
        for call in [
            evidence(json!([file("a", 1)])),
            evidence(json!([file("a", 1), file("b", 1), file("c", 1)])),
            with("review-desk", "evidence put", twice, two),
            with("floor", "who", json!([]), json!([file("a", 1)])),
            brief(json!({ "file": 1 })),
            brief(json!({ "file": -1 })),
            brief(json!({ "file": "0" })),
            brief(json!({ "files": [0] })),
            brief(json!({ "file": 0, "name": "x" })),
            brief(json!([0])),
            brief(json!(0)),
            nobody,
            as_file,
        ] {
            refused(call, Code::Malformed);
        }
        for bad in [
            json!(["a", 1, 1]),
            json!({ "name": "a", "size": 1 }),
            json!({ "name": "a", "size": -1, "modified": 1 }),
        ] {
            refused(evidence(json!([bad, file("b", 1)])), Code::Malformed);
        }
        for name in [
            "", "/a", "a/", "a//b", ".", "..", "../a", "a/../b", "a/./b", "a\nb", "a\u{0}",
            "a\u{85}",
        ] {
            refused(evidence(json!([file("a", 1), file(name, 1)])), Code::File);
        }
        let most = 64 << 20;
        assert!(ask(evidence(json!([file("a", 1), file("b", most - 1)]))).is_ok());
        for size in [most, u64::MAX] {
            refused(
                evidence(json!([file("a", 1), file("b", size)])),
                Code::TooLarge,
            );
        }
        let many = |n: usize| {
            let files: Vec<_> = (0..=n).map(|n| file(&n.to_string(), 0)).collect();
            let of: Vec<_> = (1..=n).collect();
            let args =
                json!([["--review", "7"], ["--file", { "file": 0 }], ["--dir", { "files": of }]]);
            with("review-desk", "evidence put", args, json!(files))
        };
        assert!(ask(many(999)).is_ok());
        refused(many(1000), Code::TooLarge);
    }

    /// Before a byte of a file is read, and before there is a folder for them.
    #[test]
    fn nothing_is_brought_for_a_call_that_is_refused() {
        let macs = macs();
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &macs,
        };
        let line = json!({ "call": evidence(json!([file("a", 1)])) }).to_string();
        let bring = |_: &Incoming| panic!("it was brought");
        let said = check.call(LAPTOP, line.as_bytes(), bring, |_| Ok::<_, Refused>(vec![]));
        assert_eq!(said.unwrap_err().code, Code::Malformed);
    }

    /// Only a program that writes there itself what comes back may say so, and the path of the user is not here.
    #[test]
    fn an_export_writes_into_the_folder_of_its_call() {
        let project = |repo| json!([["", "bread"], ["--repo", repo]]);
        let call = command("drafting-desk", "project export", project(out()));
        let allowed = ask(call).unwrap();
        let at = allowed.folder().unwrap().join("1");
        let repo = format!("--repo={}", at.display());
        let words = ["project", "export", &repo, "--", "bread"];
        assert_eq!(allowed.what(), &What::Command(words.map(Into::into).into()));
        assert_eq!(allowed.out(), Some((at.as_path(), "docs/solution/*")));

        let tool = |with| agent_tool("drafting-desk", "drafting_export", with);
        let allowed = ask(tool(json!({ "session": "bread", "repo": out() }))).unwrap();
        let at = allowed.folder().unwrap().join("0");
        assert_eq!(allowed.out(), Some((at.as_path(), "docs/desk/*")));
        let What::AgentTool { arguments, .. } = allowed.what() else {
            panic!()
        };
        assert_eq!(arguments, &json!({ "session": "bread", "repo": at }));

        // From one that cannot take them yet. What it sends is not said again.
        let old = [
            command("drafting-desk", "project export", project(json!("/u/ann"))),
            command("drafting-desk", "project export", json!([["", "bread"]])),
            command("drafting-desk", "export", json!([["--repo", "."]])),
            tool(json!({ "session": "bread", "repo": "/u/ann" })),
            tool(json!({ "session": "bread" })),
        ];
        for call in old {
            let said = refused(call, Code::File);
            assert_eq!(said, "This writes a folder, and the Millryte that sent this call cannot take one yet. Update Millryte on your Mac, and open a new session. Nothing was done.");
        }
        for bad in [
            json!({}),
            json!({ "out": false }),
            json!({ "out": "/u/ann" }),
            json!({ "out": true, "at": "/u/ann" }),
            json!({ "files": [] }),
            json!([true]),
            json!(true),
        ] {
            let call = command("drafting-desk", "project export", project(bad.clone()));
            assert!(!refused(call, Code::Malformed).contains("/ann"));
            let said = refused(tool(json!({ "repo": bad })), Code::NotAllowed);
            assert!(!said.contains("/ann"), "{said}");
        }
        let twice = json!([["", "bread"], ["--repo", out()], ["--repo", out()]]);
        let twice = command("drafting-desk", "project export", twice);
        refused(twice, Code::Malformed);
        // Nowhere else.
        let elsewhere = command("floor", "say", json!([["", out()]]));
        refused(elsewhere, Code::Malformed);
        let elsewhere = agent_tool("floor", "floor_say", json!({ "body": out() }));
        refused(elsewhere, Code::NotAllowed);
    }

    /// The same number with other contents would otherwise be answered with what became of the first ones.
    #[test]
    fn the_sum_of_a_call_has_its_files_and_not_its_folder() {
        let home = tempfile::tempdir().unwrap();
        let folders = crate::across::folder::Folders::new(home.path());
        let sum = |call: Value, mut bytes: &[u8]| {
            let macs = macs();
            let check = Check {
                lists: Lists::built_in(),
                me: TOWER,
                macs: &macs,
            };
            let line = json!({ "call": call }).to_string();
            let until = crate::across::calls::steady() + 20_000;
            let bring = |all: &Incoming| folders.bring(LAPTOP, all, &mut bytes, until);
            let said = check.call(LAPTOP, line.as_bytes(), bring, |_| Ok::<_, Refused>(vec![]));
            said.unwrap().sum().unwrap().to_string()
        };
        let call = |name, modified| {
            let mut c = evidence(json!([file("a", 1), file(name, 1)]));
            c["files"][1]["modified"] = json!(modified);
            c
        };
        let one = sum(call("b", 1), b"xy");
        assert_eq!(sum(call("b", 1), b"xy"), one);
        for other in [
            sum(call("b", 1), b"xz"),
            sum(call("b", 2), b"xy"),
            sum(call("c", 1), b"xy"),
        ] {
            assert_ne!(other, one);
        }
        let picture = || figures(json!([{ "png": { "file": 0 } }]), json!([file("a", 1)]));
        let one = sum(picture(), b"x");
        assert_eq!(sum(picture(), b"x"), one);
        assert_ne!(sum(picture(), b"y"), one);
    }

    #[test]
    fn an_agent_tool_is_checked_with_every_argument() {
        let good = json!({ "body": "x", "topic": "orders" });
        let allowed = ask(agent_tool("floor", "floor_say", good.clone())).unwrap();
        let want = What::AgentTool {
            name: "floor_say".into(),
            arguments: good,
        };
        assert_eq!(allowed.what(), &want);
        let none = ask(agent_tool("floor", "floor_guide", json!(null))).unwrap();
        assert!(
            matches!(none.what(), What::AgentTool { arguments, .. } if *arguments == json!({}))
        );
        for (tool, name, with) in [
            ("floor", "floor_close", json!({})),
            ("rulebook", "floor_say", json!({})),
            ("floor", "say", json!({})),
            ("floor", "floor_say", json!({ "db": "x" })),
            (
                "review-desk",
                "review_brief",
                json!({ "brief": { "confirmed": true } }),
            ),
            (
                "review-desk",
                "review_brief",
                json!({ "brief.headline": "x" }),
            ),
            (
                "review-desk",
                "review_message",
                json!({ "step": "approve" }),
            ),
            (
                "review-desk",
                "review_message",
                json!({ "step": ["approve"] }),
            ),
            (
                "review-desk",
                "review_findings",
                json!({ "change": [{ "became": ["accepted"] }] }),
            ),
            (
                "review-desk",
                "review_brief",
                json!({ "brief": ["positional", true] }),
            ),
            ("review-desk", "review_brief", json!({ "brief": "x" })),
            ("review-desk", "review_read", json!({ "parts": "anything" })),
            (
                "review-desk",
                "review_read",
                json!({ "parts": [["anything"]] }),
            ),
            ("floor", "floor_say", json!({ "body": ["x", ["y"]] })),
        ] {
            refused(agent_tool(tool, name, with), Code::NotAllowed);
        }
        refused(agent_tool("floor", "floor_say", json!([])), Code::Malformed);
        for (name, with) in [
            ("drafting_add", json!({ "figures": [{ "png": "/a.png" }] })),
            ("drafting_export", json!({ "session": "a" })),
            ("drafting_export", json!({ "repo": "/a" })),
            ("drafting_export", json!({ "verify": "/a" })),
        ] {
            refused(agent_tool("drafting-desk", name, with), Code::File);
        }
        let figure = json!({ "session": "a", "figures": [{ "title": "a" }] });
        assert!(ask(agent_tool("drafting-desk", "drafting_add", figure)).is_ok());
    }

    #[test]
    fn a_mac_that_may_not_sign_off_can_take_a_review_and_release_it() {
        let round = json!([["--repo", "a/b"], ["--pr", "7"], ["--head", "c0ffee"]]);
        let taken = json!([["--review", "7"], ["--session", "a"]]);
        for (words, args) in [
            ("review take", round),
            ("review take", taken),
            ("review release", json!([["--review", "7"]])),
        ] {
            let allowed = ask(command("review-desk", words, args)).unwrap();
            let caller: Value = serde_json::from_str(allowed.caller()).unwrap();
            assert_eq!(caller["sign_off"], false, "{words}");
        }
        let more = json!([["--review", "7"], ["--approve"]]);
        let said = ask(command("review-desk", "review take", more));
        assert_eq!(said.unwrap_err().code, Code::NotAllowed);
    }

    /// Review Desk goes by the right in the caller: without it, `review_post` posts only what the user has approved.
    #[test]
    fn posting_a_review_goes_over_with_the_right_of_that_mac_and_no_word_of_a_go_ahead() {
        let good = json!({ "review": 12, "session": "a" });
        for right in [false, true] {
            let macs = Macs {
                mac: RefCell::new(mac("Laptop", right)),
                ..macs()
            };
            let line = json!({ "call": agent_tool("review-desk", "review_post", good.clone()) });
            let allowed = ask_with(&macs, LAPTOP, line.to_string().as_bytes()).unwrap();
            let want = What::AgentTool {
                name: "review_post".into(),
                arguments: good.clone(),
            };
            assert_eq!(allowed.what(), &want);
            let caller: Value = serde_json::from_str(allowed.caller()).unwrap();
            assert_eq!(caller["sign_off"], right);
        }
        for more in ["go_ahead_at", "go_ahead_file", "sign_off", "basis"] {
            let mut with = good.clone();
            with[more] = json!("x");
            let said = ask(agent_tool("review-desk", "review_post", with));
            assert_eq!(said.unwrap_err().code, Code::NotAllowed, "{more}");
        }
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        let line = |l: &str| ask_with(&macs(), LAPTOP, l.as_bytes()).unwrap_err().code;
        for l in [
            "",
            "{",
            "[]",
            "null",
            "{}",
            r#"{"call":null}"#,
            r#"{"call":[]}"#,
            "{} {}",
        ] {
            assert_eq!(line(l), Code::Malformed, "{l}");
        }
        assert_eq!(line(r#"{"run":{}}"#), Code::UnknownKind);
        let good = command("floor", "who", json!([]));
        assert!(ask(good.clone()).is_ok());
        assert_eq!(
            line(&json!({ "call": good, "list": {} }).to_string()),
            Code::Malformed
        );
        assert_eq!(line(&" ".repeat(LINE + 1)), Code::TooLarge);
        // Every fact that it needs has to be there.
        for needed in [
            "number",
            "kind",
            "tool",
            "command",
            "args",
            "start_within",
            "from",
        ] {
            let mut without = good.clone();
            without.as_object_mut().unwrap().remove(needed);
            refused(without, Code::Malformed);
        }
        for number in [
            "",
            "7f3a",
            &NUMBER.to_uppercase(),
            &"g".repeat(32),
            &"é".repeat(16),
        ] {
            let mut with = good.clone();
            with["number"] = json!(number);
            refused(with, Code::Malformed);
        }
        let mut other = good.clone();
        other["kind"] = json!("shell");
        refused(other, Code::UnknownKind);
        let mut page = good;
        page["kind"] = json!("page");
        refused(page, Code::NotAllowed);
    }

    fn on_page(call: &Value) -> Result<Change, Refused> {
        let macs = macs();
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &macs,
        };
        check.change(LAPTOP, json!({ "call": call }).to_string().as_bytes())
    }

    fn a_change() -> Value {
        json!({ "number": NUMBER, "kind": "page", "tool": "floor", "method": "POST", "path": "/close", "headers": [],
            "start_within": 20, "files": [] })
    }

    #[test]
    fn a_change_that_is_not_as_agreed_is_refused() {
        let good = a_change();
        assert_eq!(on_page(&good).unwrap().size(), 0);
        let mut long = good.clone();
        long["start_within"] = json!(u64::MAX);
        assert_eq!(on_page(&long).unwrap().start_within(), 60);
        for needed in [
            "number",
            "tool",
            "method",
            "path",
            "headers",
            "start_within",
        ] {
            let mut without = good.clone();
            without.as_object_mut().unwrap().remove(needed);
            assert_eq!(
                on_page(&without).unwrap_err().code,
                Code::Malformed,
                "{needed}"
            );
        }
        let body = json!({ "name": "", "size": 1, "modified": 0 });
        for (field, bad) in [
            ("number", json!(NUMBER.to_uppercase())),
            ("method", json!("post")),
            ("method", json!("GET")),
            ("method", json!("POST /decide HTTP/1.1\r\nA: b")),
            ("path", json!("//close")),
            ("path", json!("/close\r\nA: b")),
            ("path", json!("/a/../close")),
            ("headers", json!([["a", "b\r\nc: d"]])),
            ("command", json!("say")),
            ("args", json!([])),
            ("arguments", json!({})),
            ("stdin", json!(0)),
            ("files", json!([body, body])),
            ("files", json!([["", 1, 0]])),
            ("files", json!([{ "name": "", "size": 1 }])),
            ("files", json!([{ "name": "", "size": -1, "modified": 0 }])),
        ] {
            let mut with = good.clone();
            with[field] = bad.clone();
            let code = on_page(&with).unwrap_err().code;
            assert_eq!(code, Code::Malformed, "{field}: {bad}");
        }
        for (field, bad, code) in [
            ("path", json!("/new"), Code::NotAllowed),
            ("method", json!("PUT"), Code::NotAllowed),
            (
                "path",
                json!(format!("/close?{}", "a".repeat(PAGE))),
                Code::TooLarge,
            ),
        ] {
            let mut with = good.clone();
            with[field] = bad;
            assert_eq!(on_page(&with).unwrap_err().code, code, "{field}");
        }
        // What it says can hold a sign-in, and the refusal is shown.
        for field in [
            "number",
            "method",
            "path",
            "headers",
            "start_within",
            "files",
        ] {
            let mut with = good.clone();
            with[field] = json!("marked-word");
            let said = format!("{:?}", on_page(&with).unwrap_err());
            assert!(!said.contains("marked-word"), "{field}: {said}");
        }
        // What stands after the `?` is not compared, and nobody needs a `from`.
        let mut with = good;
        with["path"] = json!("/close?a=/../b");
        with["from"] = json!([]);
        on_page(&with).unwrap();
    }

    #[test]
    fn a_message_stands_if_its_body_says_so_in_any_way() {
        for (body, want) in [
            (r#"{}"#, Ok(false)),
            (r#"{"stands":false}"#, Ok(false)),
            (r#"{"a":{"stands":true},"b":["stands",true]}"#, Ok(false)),
            (r#"{"Stands":true}"#, Ok(false)),
            (r#"{"stands":true}"#, Ok(true)),
            (r#" {"text":"a","st\u0061nds" : true} "#, Ok(true)),
            (r#"{"stands":null}"#, Ok(true)),
            (r#"{"stands":0}"#, Ok(true)),
            (r#"{"stands":-1}"#, Ok(true)),
            (r#"{"stands":0.5}"#, Ok(true)),
            (r#"{"stands":"false"}"#, Ok(true)),
            (r#"{"stands":"f\u0061lse"}"#, Ok(true)),
            (r#"{"stands":[false]}"#, Ok(true)),
            (r#"{"stands":{"a":false}}"#, Ok(true)),
            (r#"{"stands":false,"stands":false}"#, Err(())),
            (r#"{"stands":false,"st\u0061nds":true}"#, Err(())),
            (r#"{"stands":false} {"stands":true}"#, Err(())),
            (r#"[{"stands":true}]"#, Err(())),
            (r#""stands""#, Err(())),
            ("stands=true", Err(())),
            ("", Err(())),
        ] {
            let says = says(body.as_bytes(), "stands").map_err(|r| {
                assert_eq!(r.code, Code::Malformed);
            });
            assert_eq!(says, want, "{body}");
        }
        assert!(says(b"{\"a\":\"\xff\"}", "stands").is_err());
    }

    #[test]
    fn a_change_shows_nothing_of_what_the_page_sends() {
        let mut call = a_change();
        call["path"] = json!("/close?a=marked-word");
        call["headers"] = json!([["cookie", "marked-word"]]);
        call["files"] = json!([{ "name": "marked-word", "size": 11, "modified": 0 }]);
        let macs = macs();
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &macs,
        };
        let change = on_page(&call).unwrap();
        let shown = format!("{change:?}");
        let note = |_: &Allowed| Ok::<_, Refused>(vec![]);
        let allowed = check
            .changed(LAPTOP, change, b"marked-word".to_vec(), note)
            .unwrap();
        assert_eq!((allowed.name(), allowed.sum()), ("POST /close", None));
        assert_eq!((allowed.folder(), allowed.folder_name()), (None, None));
        for shown in [shown, format!("{allowed:?}")] {
            assert!(
                !shown.contains("marked-word") && !shown.contains("109, 97"),
                "{shown}"
            );
        }
        let less = check.changed(LAPTOP, on_page(&call).unwrap(), b"marked".to_vec(), note);
        assert_eq!(less.unwrap_err().code, Code::Malformed);
    }

    #[test]
    fn the_mac_is_the_one_whose_key_it_is() {
        let mut call = command("floor", "who", json!([]));
        let lies = json!({ "mac": TOWER, "mac_name": "Tower", "here": true, "sign_off": true, "lost": ["x"], "call": "x", "format": 2 });
        for (field, lie) in lies.as_object().unwrap() {
            call[field] = lie.clone();
            call["from"][field] = lie.clone();
        }
        for name in ["MILLRYTE_CALLER", "Millryte-Caller", "millryte_caller"] {
            call[name] = lies.clone();
            call["from"][name] = lies.clone();
        }
        call["from"]["session"] = json!("");
        call["from"]["agent"]["floor"] = json!("baker");
        let allowed = ask(call).unwrap();
        let caller: Value = serde_json::from_str(allowed.caller()).unwrap();
        let want = json!({ "format": 1, "mac": LAPTOP, "mac_name": "Laptop", "here": false, "project": "bakery",
            "workspace": "9f2c1a7b", "session": null, "agent": { "floor": "baker", "rulebook": null },
            "sign_off": false, "call": NUMBER, "lost": [] });
        assert_eq!(caller, want);
        assert_eq!((allowed.mac(), allowed.number()), (LAPTOP, NUMBER));
    }

    #[test]
    fn a_name_has_nothing_in_it_that_cannot_be_seen() {
        let of = |name: String| {
            let mut call = command("floor", "who", json!([]));
            call["from"]["project"] = json!(name);
            ask(call)
        };
        for c in [
            '\u{ad}',
            '\u{61c}',
            '\u{180e}',
            '\u{200b}',
            '\u{200e}',
            '\u{200f}',
            '\u{2028}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{206f}',
            '\u{feff}',
            '\u{fff9}',
            '\u{e0041}',
            '\u{7f}',
            '\u{9b}',
        ] {
            assert!(of(format!("ba{c}kery")).is_err(), "{c:?}");
        }
        for name in [
            "نامه\u{200c}ها",
            "👩\u{200d}🍳 ❤\u{fe0f}",
            "Bäckerei – 2 (neu)",
            "パン屋",
        ] {
            assert!(of(name.into()).is_ok(), "{name}");
        }
    }

    #[test]
    fn the_names_of_the_agent_are_passed_on_and_have_to_be_names() {
        let with = |field: &str, v: &str| {
            let mut call = command("floor", "who", json!([]));
            match field.split_once('.') {
                Some((a, b)) => call["from"][a][b] = json!(v),
                None => call["from"][field] = json!(v),
            }
            call
        };
        let fields = [
            "project",
            "workspace",
            "session",
            "agent.floor",
            "agent.rulebook",
        ];
        for field in fields {
            // Empty is nobody.
            for (v, want) in [("0a1b2c3d", json!("0a1b2c3d")), ("", json!(null))] {
                let allowed = ask(with(field, v)).unwrap();
                let caller: Value = serde_json::from_str(allowed.caller()).unwrap();
                let at = format!("/{}", field.replace('.', "/"));
                assert_eq!(caller.pointer(&at), Some(&want), "{field}");
            }
            let long = "a".repeat(256);
            for bad in [
                "a\nbcdefg",
                "a\u{0}bcdefg",
                "\u{1b}[2Jabcd",
                "a\u{202e}bcde",
                &long,
            ] {
                refused(with(field, bad), Code::Malformed);
            }
        }
        // "é" as one character and as two, and an emoji that is made of three.
        for good in ["caf\u{e9}", "cafe\u{301}", "🥐 \u{1f469}\u{200d}\u{1f373}"] {
            assert!(ask(with("project", good)).is_ok(), "{good}");
        }
        for bad in ["../..", "a/b", "/", ".", ".."] {
            refused(with("project", bad), Code::Malformed);
        }
        refused(with("session", "a/b"), Code::Malformed);
        // Tools use this form for an agent.
        assert!(ask(with("agent.floor", "bakery/9f2c1a7b")).is_ok());
        let whole = "9f2c1a7b-0000-4000-8000-000000000001";
        for good in ["9f2c1a7b", whole, &"a".repeat(64)] {
            assert!(ask(with("workspace", good)).is_ok(), "{good}");
        }
        // A short one would fit more than one session.
        let long = "a".repeat(65);
        for bad in [
            "9",
            "9f2c1a7",
            "-f2c1a7b",
            "9f2c/a7b",
            "9f2c a7b",
            "ééééé",
            &long,
        ] {
            refused(with("workspace", bad), Code::Malformed);
        }
        // It says which one and why, and not the name itself.
        assert_eq!(
            refused(with("project", "a\u{1b}[2J"), Code::Malformed),
            "The project of this agent has a character that cannot be shown. Nothing was done."
        );
        let mut nobody = command("floor", "who", json!([]));
        nobody["from"] = json!({ "project": null, "workspace": null, "session": null, "agent": { "floor": null, "rulebook": null } });
        assert!(ask(nobody).is_ok());
    }

    #[test]
    fn it_knows_an_agent_by_its_workspace_or_else_by_its_session() {
        let agent = |workspace: &str, session: &str| {
            let mut call = command("floor", "who", json!([]));
            call["from"]["workspace"] = json!(workspace);
            call["from"]["session"] = json!(session);
            ask(call).unwrap().agent().map(str::to_owned)
        };
        let same = Some("workspace 9f2c1a7b".to_owned());
        // The session of an agent in Allele changes after `/clear`.
        assert_eq!(agent("9f2c1a7b", "a"), same);
        assert_eq!(agent("9f2c1a7b", ""), same);
        assert_eq!(agent("", "9f2c1a7b"), Some("session 9f2c1a7b".into()));
        assert_eq!(agent("", ""), None);
    }

    #[test]
    fn the_tool_is_told_which_calls_were_lost() {
        let macs = macs();
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &macs,
        };
        let line = json!({ "call": command("floor", "inbox", json!([])) }).to_string();
        let lost = vec!["a".repeat(32)];
        let said = check.call(LAPTOP, line.as_bytes(), bring, |_| {
            Ok::<_, Refused>(lost.clone())
        });
        let caller: Value = serde_json::from_str(said.unwrap().caller()).unwrap();
        assert_eq!(caller["lost"], json!(lost));
    }

    #[test]
    fn a_mac_that_is_not_approved_gets_nothing() {
        let line = json!({ "call": command("floor", "who", json!([])) }).to_string();
        let code = |macs: &Macs, mac| ask_with(macs, mac, line.as_bytes()).unwrap_err().code;
        let other = "a".repeat(64);
        assert_eq!(code(&macs(), &other), Code::NotApproved);
        // It does not learn whether its call was a good one.
        let said = ask_with(&macs(), &other, b"{").unwrap_err();
        assert_eq!(said.code, Code::NotApproved);
        // Removed while its call was looked at.
        let removed = Macs {
            then: Some((2, None)),
            ..macs()
        };
        assert_eq!(code(&removed, LAPTOP), Code::NotApproved);
    }

    #[test]
    fn the_right_to_sign_off_is_that_of_the_last_moment() {
        let line = json!({ "call": command("floor", "who", json!([])) }).to_string();
        let changed = Macs {
            mac: RefCell::new(mac("Laptop", true)),
            then: Some((2, mac("Laptop 2", false))),
            ..macs()
        };
        let allowed = ask_with(&changed, LAPTOP, line.as_bytes()).unwrap();
        let caller: Value = serde_json::from_str(allowed.caller()).unwrap();
        assert_eq!(
            (&caller["sign_off"], &caller["mac_name"]),
            (&json!(false), &json!("Laptop 2"))
        );
    }

    /// Two rules of the tools: an id has exactly this form, and a call with this Mac's own id was made here.
    #[test]
    fn it_never_makes_a_caller_that_a_tool_refuses() {
        /// Lets everybody in, so that only the check is left.
        struct All;
        impl Approved for All {
            fn while_approved<T>(&self, _: &str, f: impl FnOnce(&Mac) -> T) -> Option<T> {
                mac("Laptop", true).as_ref().map(f)
            }
        }
        let line = json!({ "call": command("floor", "who", json!([])) }).to_string();
        let ask = |me: &str, mac: &str| {
            let check = Check {
                lists: Lists::built_in(),
                me,
                macs: &All,
            };
            check.call(mac, line.as_bytes(), bring, |_| Ok::<_, Refused>(vec![]))
        };
        let allowed = ask(TOWER, LAPTOP).unwrap();
        let caller: Value = serde_json::from_str(allowed.caller()).unwrap();
        assert_eq!(
            (&caller["mac"], &caller["here"]),
            (&json!(LAPTOP), &json!(false))
        );
        assert_eq!(ask(TOWER, TOWER).unwrap_err().code, Code::NotApproved);
        let (short, long) = (&LAPTOP[1..], format!("{LAPTOP}a"));
        let (upper, other) = (LAPTOP.to_uppercase(), LAPTOP.replacen('3', "g", 1));
        for wrong in ["", "x", short, &long, &upper, &other] {
            assert_eq!(
                ask(TOWER, wrong).unwrap_err().code,
                Code::NotApproved,
                "{wrong}"
            );
            // Then nobody can tell whether the call comes from this Mac.
            assert_eq!(
                ask(wrong, LAPTOP).unwrap_err().code,
                Code::Unavailable,
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_call_that_cannot_be_noted_is_refused() {
        let macs = macs();
        let check = Check {
            lists: Lists::built_in(),
            me: TOWER,
            macs: &macs,
        };
        let line = json!({ "call": command("floor", "who", json!([])) }).to_string();
        let full = Refused::new(Code::Unavailable, "The disk is full");
        let said = check.call(LAPTOP, line.as_bytes(), bring, |_| Err(full.clone()));
        assert_eq!(said.unwrap_err(), full);
        assert_eq!(
            full.line(),
            r#"{"refused":{"code":"unavailable","text":"The disk is full. Nothing was done."}}"#
        );
    }

    #[test]
    fn it_says_which_commands_wait_and_for_how_long_a_start_may_take() {
        let inbox = |args| ask(command("floor", "inbox", args)).unwrap();
        assert!(inbox(json!([["--wait"]])).waits());
        // Also with something behind it.
        assert!(inbox(json!([["--wait"], ["--timeout", "5"]])).waits());
        assert!(!inbox(json!([["--timeout", "5"]])).waits());
        assert!(ask(command("floor", "report", json!([["--in", "5m"]])))
            .unwrap()
            .waits());
        let mut long = command("floor", "who", json!([]));
        assert_eq!(ask(long.clone()).unwrap().start_within(), 41);
        long["start_within"] = json!(u64::MAX);
        assert_eq!(ask(long).unwrap().start_within(), 60);
    }
}
